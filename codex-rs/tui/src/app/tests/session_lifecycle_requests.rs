#[path = "archived_thread_tests.rs"]
mod archived_thread_tests;
#[path = "daybreak_selection_tests.rs"]
mod daybreak_selection;
#[path = "dynamic_tool_test_support.rs"]
mod dynamic_tool_test_support;

use super::realtime_requests::test_agent_message;
use super::realtime_requests::test_user_message;
use super::*;
use crate::app::session_lifecycle::FreshSessionStart;
use crate::app_event::TranscriptExportDestination;
use crate::bottom_pane::BottomPaneView;
use crate::test_support::boxed_future;
use app_test_support::create_fake_paginated_rollout;
use app_test_support::create_fake_parented_rollout_with_source;
use app_test_support::create_fake_rollout;
use app_test_support::rollout_path;
use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::JSONRPCMessage;
use codex_app_server_protocol::JSONRPCRequest;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::ThreadHistoryMode;
use codex_app_server_protocol::ThreadItemsListCursor;
use codex_app_server_protocol::ThreadItemsListParams;
use codex_app_server_protocol::ThreadItemsListResponse;
use codex_app_server_protocol::ThreadStatus;
use codex_context_fragments::side_conversation_boundary;
use codex_protocol::AgentPath;
use codex_protocol::items::AgentMessageContent;
use codex_protocol::items::AgentMessageItem;
use codex_protocol::items::EnteredReviewModeItem;
use codex_protocol::items::ExitedReviewModeItem;
use codex_protocol::items::TurnItem;
use codex_protocol::items::UserMessageItem;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::ReviewTarget;
use codex_protocol::user_input::UserInput as CoreUserInput;
use codex_state::SqliteConfig;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use std::sync::Mutex;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;







fn completed_item(id: ThreadId, turn: &str, item: ThreadItemPayload) -> ServerNotification {
    use codex_app_server_protocol::ItemCompletedNotification;
    ServerNotification::ItemCompleted(ItemCompletedNotification::new(
        id.to_string(),
        turn.into(),
        item,
        /*started_at_ms*/ None,
        /*completed_at_ms*/ 1,
    ))
}

fn is_user_turn(event: &AppEvent) -> bool {
    let (AppEvent::SubmitThreadOp { op, .. } | AppEvent::CodexOp(op)) = event else {
        return false;
    };
    matches!(op, Op::UserTurn { .. })
}







fn question_item(id: ThreadId, request: &str) -> ServerNotification {
    let mut item = test_agent_message(request, "Which way?");
    if let ThreadItemPayload::AgentMessage { questions, .. } = &mut item {
        *questions = Some(vec![codex_app_server_protocol::AsyncUserInputQuestion {
            title: "Which way?".into(),
            options: None,
        }]);
    }
    completed_item(id, "current", item)
}

fn start_question_draft(chat: &mut crate::chatwidget::ChatWidget, id: ThreadId) {
    chat.handle_server_notification(
        turn_started_notification(id, "current"),
        /*replay_kind*/ None,
    );
    chat.apply_external_edit("main draft".into());
    for request in ["started", "untouched"] {
        chat.handle_server_notification(question_item(id, request), /*replay_kind*/ None);
    }
    chat.handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    chat.handle_paste("North".into());
}

#[tokio::test]
async fn cloud_question_draft_survives_a_partial_preload_until_its_outcome_arrives() {
    let mut app = make_test_app().await;
    let id = ThreadId::new();
    app.configure_test_session(test_thread_session(id, test_path_buf("/tmp/project")));
    let chat = &mut app.thread_ledger.current_mut().chat_widget;
    start_question_draft(chat, id);
    chat.thread_params_mode = crate::ThreadParamsMode::Cloud;
    chat.begin_cloud_connection(id, /*thread_name*/ None);
    let mut store = ThreadEventStore::new(THREAD_EVENT_CHANNEL_CAPACITY);
    store.set_session(
        test_thread_session(id, test_path_buf("/tmp/project")),
        vec![test_turn("older", TurnStatus::Completed, vec![])],
    );
    app.replay_thread_snapshot(store.snapshot(), /*resume_restored_queue*/ false);
    let chat = &mut app.thread_ledger.current_mut().chat_widget;
    chat.finish_cloud_connection(id);
    chat.handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    assert!(render_bottom_popup(chat, /*width*/ 80).contains("North"));
    chat.handle_server_notification(
        turn_completed_notification(id, "current", TurnStatus::Interrupted),
        /*replay_kind*/ None,
    );
    assert!(!chat.needs_question_answer_history());
    assert_eq!(chat.composer_text_with_pending(), "main draft");
}

#[tokio::test]
async fn replayed_start_and_question_cannot_reopen_a_settled_turn() {
    let interrupted = Turn {
        items_view: codex_app_server_protocol::TurnItemsView::NotLoaded,
        ..test_turn("current", TurnStatus::Interrupted, vec![])
    };
    for turns in [
        vec![test_turn("current", TurnStatus::Failed, vec![])],
        vec![interrupted.clone()],
        vec![
            interrupted,
            test_turn("newer", TurnStatus::InProgress, vec![]),
        ],
    ] {
        let mut app = make_test_app().await;
        let id = ThreadId::new();
        app.configure_test_session(test_thread_session(id, test_path_buf("/tmp/project")));
        start_question_draft(&mut app.thread_ledger.current_mut().chat_widget, id);
        // Restore an idle widget with a retained draft; a stale start must not restart it.
        app.thread_ledger.current_mut().chat_widget.handle_server_notification(
            turn_completed_notification(id, "current", TurnStatus::Completed),
            /*replay_kind*/ None,
        );
        let mut store = ThreadEventStore::new(THREAD_EVENT_CHANNEL_CAPACITY);
        store.input_state = app.thread_ledger.current_mut().chat_widget.capture_thread_input_state();
        let newer = turns.len() > 1;
        store.set_turns(turns);
        store.push_notification(turn_started_notification(id, "current"));
        store.push_notification(question_item(id, "late"));
        app.thread_ledger.current_mut().chat_widget = make_chatwidget_manual_with_sender().await.0;
        app.replay_thread_snapshot(store.snapshot(), /*resume_restored_queue*/ false);
        assert!(!app.thread_ledger.current_mut().chat_widget.needs_question_answer_history());
        assert_eq!(app.thread_ledger.current_mut().chat_widget.is_agent_turn_running(), newer);
        assert_eq!(app.thread_ledger.current_mut().chat_widget.last_turn_id(), newer.then_some("newer"));
    }
}

#[tokio::test]
async fn superseded_question_draft_still_suppresses_a_replayed_skip() {
    let mut app = make_test_app().await;
    let id = ThreadId::new();
    app.configure_test_session(test_thread_session(id, test_path_buf("/tmp/project")));
    let chat = &mut app.thread_ledger.current_mut().chat_widget;
    chat.handle_server_notification(question_item(id, "skipped"), /*replay_kind*/ None);
    chat.handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    chat.handle_key_event(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
    assert!(!chat.needs_question_answer_history());
    start_question_draft(chat, id);
    let mut store = ThreadEventStore::new(THREAD_EVENT_CHANNEL_CAPACITY);
    store.input_state = chat.capture_thread_input_state();
    store.push_notification(question_item(id, "skipped"));
    store.push_notification(turn_started_notification(id, "newer"));
    app.thread_ledger.current_mut().chat_widget = make_chatwidget_manual_with_sender().await.0;
    app.replay_thread_snapshot(store.snapshot(), /*resume_restored_queue*/ false);
    assert!(!app.thread_ledger.current_mut().chat_widget.needs_question_answer_history());
    app.thread_ledger.current_mut().chat_widget
        .handle_server_notification(question_item(id, "skipped"), /*replay_kind*/ None);
    assert!(!app.thread_ledger.current_mut().chat_widget.needs_question_answer_history());
}

#[tokio::test]
async fn question_replay_keeps_drafts_only_for_the_same_successful_turn() {
    for (turn, status) in [
        ("current", TurnStatus::Completed),
        ("current", TurnStatus::Failed),
        ("current", TurnStatus::Interrupted),
        ("newer", TurnStatus::Completed),
    ] {
        for cloud in [false, true] {
            let (mut app, _events, mut ops) = make_test_app_with_channels().await;
            let id = ThreadId::new();
            app.configure_test_session(test_thread_session(id, test_path_buf("/tmp/project")));
            let chat = &mut app.thread_ledger.current_mut().chat_widget;
            start_question_draft(chat, id);
            let mut store = ThreadEventStore::new(THREAD_EVENT_CHANNEL_CAPACITY);
            if cloud {
                chat.thread_params_mode = crate::ThreadParamsMode::Cloud;
                chat.begin_cloud_connection(id, /*thread_name*/ None);
                store.set_turns(vec![Turn {
                    started_at: Some(0),
                    ..test_turn("current", TurnStatus::InProgress, vec![])
                }]);
            } else {
                // The saved panel already survived completion. Older events must not expire it.
                chat.handle_server_notification(
                    turn_completed_notification(id, "current", TurnStatus::Completed),
                    /*replay_kind*/ None,
                );
                store.input_state = chat.capture_thread_input_state();
                let (widget, _tx, _rx, new_ops) = make_chatwidget_manual_with_sender().await;
                app.thread_ledger.current_mut().chat_widget = widget;
                ops = new_ops;
                // A bounded buffer can retain only the completion after evicting the start.
                if turn == "newer" {
                    store.push_notification(turn_started_notification(id, "older"));
                    store.push_notification(question_item(id, "during-switch"));
                } else if status == TurnStatus::Completed {
                    store.set_turns(vec![test_turn("older", TurnStatus::Completed, vec![])]);
                }
            }
            let keep = turn == "current" && status == TurnStatus::Completed;
            // Even without its start event, an explicitly later turn supersedes the draft.
            let mut completion = turn_completed_notification(id, turn, status.clone());
            if turn == "newer"
                && let ServerNotification::TurnCompleted(done) = &mut completion
            {
                done.turn.started_at = Some(1);
            }
            store.push_notification(completion);
            app.replay_thread_snapshot(store.snapshot(), /*resume_restored_queue*/ false);
            let chat = &mut app.thread_ledger.current_mut().chat_widget;
            if cloud {
                // The connection handoff collapses the panel. Reopen it to check the draft.
                chat.finish_cloud_connection(id);
                chat.handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
            }
            let panel = render_bottom_popup(chat, /*width*/ 80);
            assert_eq!(chat.needs_question_answer_history(), keep);
            assert!(!panel.contains("1 of 2"), "{panel}");
            assert_eq!(
                panel.contains("North"),
                keep,
                "cloud={cloud} {status:?} {turn} {panel}"
            );
            assert_eq!(chat.composer_text_with_pending(), "main draft");
            assert!(
                !std::iter::from_fn(|| ops.try_recv().ok())
                    .any(|op| matches!(op, Op::UserTurn { .. }))
            );
        }
    }
}


fn text_input(text: &str) -> Vec<UserInput> {
    vec![UserInput::Text {
        text: text.into(),
        text_elements: vec![],
    }]
}










pub(super) type RecordedRequests = Arc<Mutex<Vec<JSONRPCRequest>>>;
pub(super) type RecordingAppServer = (AppServerSession, RecordedRequests, JoinHandle<Result<()>>);

async fn complete_managed_worktree_creation(
    app: &mut App,
    tui: &mut crate::tui::Tui,
    server: &mut AppServerSession,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<AppEvent>,
) -> Result<()> {
    drain_managed_worktree_start(app, server).await;
    assert!(
        app.dispatcher.managed_worktree_creation,
        "checkout task started"
    );
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await?
            .ok_or_else(|| color_eyre::eyre::eyre!("worktree creation event channel closed"))?;
        if matches!(event, AppEvent::ManagedWorktreeCreated(_)) {
            crate::boxed_future!(app.handle_event(tui, server, event)).await?;
            if let Some(created) = app.dispatcher.managed_worktree_created.take() {
                app.finish_managed_worktree(*created).await;
            }
            if let Some(transition) = app.dispatcher.managed_worktree_transition.take() {
                assert!(app.dispatcher.managed_worktree_attach.is_none());
                if let Err(error) = app
                    .switch_to_managed_worktree(tui, server, *transition)
                    .await
                {
                    app.thread_ledger.current_mut().chat_widget.add_error_message(error.to_string());
                }
                if let Some(attach) = app.dispatcher.managed_worktree_attach.take() {
                    app.attach_working_directory(tui, server, *attach).await;
                }
            }
            return Ok(());
        }
    }
}

#[tokio::test]
async fn returning_from_side_chat_reads_parent_only_when_reattaching() -> Result<()> {
    let (mut app, _home) = make_history_test_app().await?;
    enable_side_retention(&mut app)?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    tui.set_owned_screen(/*owned*/ true)?;
    let (mut server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    app.bind_test_backend(server.backend_id());
    let started = server.start_thread(&app.config).await?;
    let parent = started.session.thread_id;
    app.enqueue_primary_thread_session(started.session, started.turns)
        .await?;
    let side = server.start_thread(&app.config).await?;
    let child = side.session.thread_id;
    app.thread_ledger
        .side_threads
        .insert(child, SideThreadState::new(parent));
    app.ensure_thread_channel(child)
        .store
        .lock()
        .await
        .set_session(side.session, side.turns);

    for needs_reattach in [false, true] {
        app.select_agent_thread(&mut tui, &mut server, child)
            .await?;
        assert_eq!(app.current_displayed_thread_id(), Some(child));
        assert_eq!(
            app.terminal_resume_candidate().await.unwrap().0.thread_id,
            parent
        );
        if needs_reattach {
            app.ensure_thread_channel(parent).mark_replay_only();
            assert!(app.terminal_resume_candidate().await.is_none());
            server
                .thread_set_name(parent, "Saved parent".to_string())
                .await?;
            server
                .thread_settings_update(codex_app_server_protocol::ThreadSettingsUpdateParams {
                    thread_id: parent.to_string(),
                    permissions: Some(":workspace".into()),
                    ..Default::default()
                })
                .await?;
        }
        app.select_agent_thread(&mut tui, &mut server, parent)
            .await?;
        assert_eq!(app.current_displayed_thread_id(), Some(parent));
        if needs_reattach {
            let (session, _) = app.terminal_resume_candidate().await.unwrap();
            assert_eq!(session.thread_name.as_deref(), Some("Saved parent"));
            assert_eq!(
                session
                    .active_permission_profile
                    .as_ref()
                    .map(|p| p.id.as_str()),
                Some(":workspace")
            );
        }
        let reads = recorded_params(&requests, "thread/read");
        assert_eq!(
            reads
                .iter()
                .any(|params| params["threadId"] == parent.to_string()),
            needs_reattach
        );
    }
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn same_thread_retry_keeps_subscription_and_restores_draft() -> Result<()> {
    let (mut app, codex_home) = make_history_test_app().await?;
    let thread_id = ThreadId::from_string(
        &create_fake_rollout(
            codex_home.path(),
            "2026-01-01T00-00-00",
            "2026-01-01T00:00:00Z",
            "Saved user message",
            Some(app.config.model_provider_id.as_str()),
            /*git_info*/ None,
        )
        .expect("create rollout"),
    )?;
    let path = Some(rollout_path(
        codex_home.path(),
        "2026-01-01T00-00-00",
        &thread_id.to_string(),
    ));
    let (mut app_server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    let backend_id = app_server.backend_id();
    app.bind_test_backend(app_server.backend_id());
    app.enqueue_primary_thread_session(
        test_thread_session(thread_id, test_path_buf("/tmp/project")),
        Vec::new(),
    )
    .await?;
    app.ensure_thread_channel(thread_id).mark_external_writer();
    app.thread_ledger.current_mut().chat_widget.insert_str("Retained draft");
    app.thread_ledger.current_mut().chat_widget.show_external_writer_thread();
    crate::legacy_core::config::set_project_trust_level(
        app.config.codex_home.as_path(),
        app.config.cwd.as_path(),
        codex_protocol::config_types::TrustLevel::Trusted,
    )
    .map_err(std::io::Error::other)?;
    app.harness_overrides.cwd = Some(app.config.cwd.to_path_buf());
    requests.lock().expect("request recorder lock").clear();
    let mut tui = crate::tui::test_support::make_test_tui()?;
    app.backend_preference_context.local_cwd = None;
    app.resume_target_session(
        &mut tui,
        &mut app_server,
        crate::resume_picker::SessionTarget {
            backend_id,
            path,
            thread_id,
            cwd: None,
            history_mode: None,
        },
    )
    .await?;
    assert_eq!(
        app.backend_preference_context.local_cwd.as_deref(),
        Some(app.thread_ledger.current().chat_widget.config_ref().cwd.as_path()),
    );
    assert_eq!(recorded_params(&requests, "thread/resume").len(), 1);
    assert!(recorded_params(&requests, "thread/unsubscribe").is_empty());
    assert!(!app.thread_ledger.current_mut().chat_widget.is_external_writer_view());
    assert_eq!(
        app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(),
        "Retained draft"
    );
    proxy.abort();
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HistoryCapabilities {
    Current,
    CurrentWithLiveNotifications,
    LegacyOnly,
    LegacyOnlyUnsupportedVariant,
    FirstTurnPageUnsupported,
    LegacyDynamicToolsAndHistory,
    ForkHydrationFails,
    ReadAfterResumeFails,
    FirstOverviewReadFails,
    ItemsListFails,
    ItemsAndSummaryTurnsFail,
    ThreadListFails,
    ThreadStartFails,
    MismatchedThreadId(ThreadId),
    ThreadStartWhileShuttingDown,
    ThreadStartDuringLegacyShutdown,
    ConfigReadUnsupported(i64),
    MissingDaybreakMetadata,
    ConfigReadFails,
    ConfigRequirementsReadFails,
    LegacyRateLimits,
    LegacyRateLimitsIgnoresThreadId,
    SuperBindingsUnsupported,
}

/// Returns and resets `(thread/loaded/list, thread/read)` request counts.
fn take_backfill_counts(requests: &RecordedRequests) -> (usize, usize) {
    let requests = std::mem::take(&mut *requests.lock().expect("request recorder lock"));
    (
        requests
            .iter()
            .filter(|request| request.method == "thread/loaded/list")
            .count(),
        requests
            .iter()
            .filter(|request| request.method == "thread/read")
            .count(),
    )
}

/// Starts an embedded app server behind a loopback WebSocket proxy that records JSON-RPC methods.
pub(super) async fn start_recording_app_server(
    config: &Config,
    blocked_thread_list: Option<(ThreadId, oneshot::Sender<()>, oneshot::Receiver<()>)>,
    failed_thread_name: Option<&'static str>,
) -> Result<RecordingAppServer> {
    start_recording_app_server_with_history(
        config,
        HistoryCapabilities::Current,
        blocked_thread_list,
        failed_thread_name,
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::without_managed_config_for_tests(),
    )
    .await
}

pub(super) async fn start_recording_remote_app_server(
    config: &Config,
) -> Result<RecordingAppServer> {
    start_recording_app_server_with_history(
        config,
        HistoryCapabilities::Current,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Remote,
        LoaderOverrides::default(),
    )
    .await
}

/// Proxies a real app server while optionally rejecting modern pagination like an older server.
pub(super) async fn start_recording_app_server_with_history(
    config: &Config,
    history_capabilities: HistoryCapabilities,
    blocked_thread_list: Option<(ThreadId, oneshot::Sender<()>, oneshot::Receiver<()>)>,
    failed_thread_name: Option<&'static str>,
    thread_params_mode: crate::app_server_session::ThreadParamsMode,
    loader_overrides: LoaderOverrides,
) -> Result<RecordingAppServer> {
    start_recording_app_server_with_realtime_speech(
        config,
        history_capabilities,
        blocked_thread_list,
        failed_thread_name,
        thread_params_mode,
        RealtimeRequestBehavior::Forward,
        loader_overrides,
    )
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RealtimeRequestBehavior {
    Forward,
    AcceptStart,
    AcceptSpeech,
    AcceptSpeechAndStallStop,
}

pub(super) async fn start_recording_realtime_speech_app_server(
    config: &Config,
    realtime_behavior: RealtimeRequestBehavior,
) -> Result<RecordingAppServer> {
    start_recording_app_server_with_realtime_speech(
        config,
        HistoryCapabilities::Current,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Embedded,
        realtime_behavior,
        LoaderOverrides::default(),
    )
    .await
}

pub(super) async fn start_recording_app_server_with_realtime_speech(
    config: &Config,
    history_capabilities: HistoryCapabilities,
    mut blocked_thread_list: Option<(ThreadId, oneshot::Sender<()>, oneshot::Receiver<()>)>,
    failed_thread_name: Option<&'static str>,
    thread_params_mode: crate::app_server_session::ThreadParamsMode,
    realtime_behavior: RealtimeRequestBehavior,
    loader_overrides: LoaderOverrides,
) -> Result<RecordingAppServer> {
    let mut embedded = crate::start_embedded_app_server(
        codex_arg0::Arg0DispatchPaths::default(),
        config.clone(),
        Vec::new(),
        loader_overrides,
        /*strict_config*/ false,
        codex_config::CloudConfigBundleLoader::default(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        Default::default(),
        &mut codex_app_server_client::EmbeddedStorage::default(),
    )
    .await?;
    let permissions_reader = embedded.thread_permissions_reader();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let request_sink = Arc::clone(&requests);
    let (client, mut commands, events_tx) =
        codex_app_server_client::InProcessAppServerClient::channel_with_permissions(
            /*capacity*/ 64,
            permissions_reader,
        );
    let proxy = tokio::spawn(async move {
        let mut inventories = usize::from(failed_thread_name == Some("background"));
        let mut reject_detach = false;
        let mut reject_thread_list = history_capabilities == HistoryCapabilities::ThreadListFails;
        let mut reject_overview_read = false;
        loop {
            let command = tokio::select! {
                command = commands.recv() => command,
                event = embedded.next_event() => {
                    let Some(event) = event else { break };
                    let forward = match &event {
                        codex_app_server_client::InProcessServerEvent::ServerNotification(notification) => {
                            history_capabilities == HistoryCapabilities::CurrentWithLiveNotifications
                                || matches!(
                                    **notification,
                                    ServerNotification::ThreadSettingsUpdated(_)
                                        | ServerNotification::ConfigWarning(_)
                                )
                        }
                        _ => false,
                    };
                    if forward && events_tx.send(event).is_err() {
                        break;
                    }
                    continue;
                }
            };
            let Some(command) = command else { break };
            match command {
                codex_app_server_client::InProcessCommand::Request {
                    request,
                    response_tx,
                } => {
                    let Ok(JSONRPCMessage::Request(recorded)) =
                        serde_json::to_value(&*request).and_then(serde_json::from_value)
                    else {
                        let result = embedded.request(*request).await?;
                        let _ = response_tx.send(Ok(result));
                        continue;
                    };
                    request_sink
                        .lock()
                        .expect("request recorder lock")
                        .push(recorded.clone());
                    if realtime_behavior == RealtimeRequestBehavior::AcceptSpeechAndStallStop
                        && recorded.method == "thread/realtime/stop"
                    {
                        std::mem::forget(response_tx);
                        continue;
                    }
                    let params = recorded.params.as_ref();
                    if recorded.method == "thread/loaded/list" {
                        reject_overview_read =
                            history_capabilities == HistoryCapabilities::FirstOverviewReadFails;
                    }
                    let legacy_history = matches!(
                        history_capabilities,
                        HistoryCapabilities::LegacyOnly
                            | HistoryCapabilities::LegacyOnlyUnsupportedVariant
                            | HistoryCapabilities::LegacyDynamicToolsAndHistory
                    );
                    let requires_pagination = match recorded.method.as_str() {
                        "thread/start" => params
                            .and_then(|params| params.get("historyMode"))
                            .is_some_and(|mode| !mode.is_null()),
                        "thread/resume" | "thread/fork" => params
                            .and_then(|params| params.get("excludeTurns"))
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false),
                        "thread/turns/list" | "thread/items/list" => true,
                        _ => false,
                    };
                    let reject_fork_hydration = history_capabilities
                        == HistoryCapabilities::ForkHydrationFails
                        && recorded.method == "thread/items/list"
                        && request_sink
                            .lock()
                            .expect("request recorder lock")
                            .iter()
                            .any(|item| item.method == "thread/fork");
                    let reject_dynamic_tools = history_capabilities
                        == HistoryCapabilities::LegacyDynamicToolsAndHistory
                        && recorded.method == "thread/start"
                        && params
                            .and_then(|params| params.get("dynamicTools"))
                            .and_then(serde_json::Value::as_array)
                            .is_some_and(|tools| {
                                tools.iter().any(|tool| tool["type"] == "namespace")
                            });
                    let fake_realtime_response = (realtime_behavior
                        == RealtimeRequestBehavior::AcceptStart
                        && recorded.method == "thread/realtime/start")
                        || (matches!(
                            realtime_behavior,
                            RealtimeRequestBehavior::AcceptSpeech
                                | RealtimeRequestBehavior::AcceptSpeechAndStallStop
                        ) && recorded.method == "thread/realtime/appendSpeech");
                    let response: codex_app_server_client::RequestResult = if fake_realtime_response
                    {
                        Ok(serde_json::json!({}))
                    } else if (matches!(
                        history_capabilities,
                        HistoryCapabilities::ItemsListFails
                            | HistoryCapabilities::ItemsAndSummaryTurnsFail
                    ) && (recorded.method == "thread/items/list"
                        || (history_capabilities == HistoryCapabilities::ItemsAndSummaryTurnsFail
                            && recorded.method == "thread/turns/list"
                            && params.is_some_and(|params| params["itemsView"] == "summary"))))
                        || (recorded.method == "thread/read"
                            && std::mem::take(&mut reject_overview_read))
                        || (history_capabilities == HistoryCapabilities::ReadAfterResumeFails
                            && recorded.method == "thread/read"
                            && request_sink
                                .lock()
                                .expect("request recorder lock")
                                .iter()
                                .any(|item| item.method == "thread/resume"))
                    {
                        Err(JSONRPCErrorError {
                            code: -32603,
                            data: None,
                            message: "saved history unavailable".to_string(),
                        })
                    } else if matches!(
                        history_capabilities,
                        HistoryCapabilities::LegacyRateLimits
                            | HistoryCapabilities::LegacyRateLimitsIgnoresThreadId
                    ) && recorded.method == "account/rateLimits/read"
                    {
                        if history_capabilities == HistoryCapabilities::LegacyRateLimits
                            && params.is_some_and(serde_json::Value::is_object)
                        {
                            Err(JSONRPCErrorError {
                                code: -32600,
                                message: "Invalid request: invalid type: map, expected unit".into(),
                                data: None,
                            })
                        } else {
                            let unit =
                                if history_capabilities == HistoryCapabilities::LegacyRateLimits {
                                    "credit"
                                } else {
                                    "usd"
                                };
                            let snapshot = serde_json::from_value(serde_json::json!({
                                "limitId": "codex", "planType": "business",
                                "individualLimit": {
                                    "unit": unit, "used": "32", "limit": "100",
                                    "remainingPercent": 68, "resetsAt": 2000000000
                                }
                            }))?;
                            Ok(serde_json::to_value(
                                super::rate_limits::account_rate_limits_response(snapshot),
                            )?)
                        }
                    } else if let HistoryCapabilities::ConfigReadUnsupported(code) =
                        history_capabilities
                        && recorded.method == "config/read"
                    {
                        Err(JSONRPCErrorError {
                            code,
                            data: None,
                            message: "unknown variant `config/read`".to_string(),
                        })
                    } else if matches!(
                        (history_capabilities, recorded.method.as_str()),
                        (HistoryCapabilities::ConfigReadFails, "config/read")
                            | (
                                HistoryCapabilities::ConfigRequirementsReadFails,
                                "configRequirements/read"
                            )
                    ) {
                        Err(JSONRPCErrorError {
                            code: -32603,
                            data: None,
                            message: "config temporarily unavailable".to_string(),
                        })
                    } else if history_capabilities == HistoryCapabilities::SuperBindingsUnsupported
                        && recorded.method == "config/value/write"
                    {
                        Err(JSONRPCErrorError {
                            code: -32600,
                            data: None,
                            message: "Invalid configuration: unknown key `super-left`".to_string(),
                        })
                    } else if matches!(
                        history_capabilities,
                        HistoryCapabilities::ThreadStartFails
                            | HistoryCapabilities::ThreadStartWhileShuttingDown
                            | HistoryCapabilities::ThreadStartDuringLegacyShutdown
                    ) && recorded.method == "thread/start"
                    {
                        let (code, message, data) = match history_capabilities {
                            HistoryCapabilities::ThreadStartWhileShuttingDown => (
                                -32600,
                                "not accepting new actions",
                                Some(serde_json::json!({ "reason": "serverShuttingDown" })),
                            ),
                            HistoryCapabilities::ThreadStartDuringLegacyShutdown => {
                                (-32600, "Server is draining; retry after reconnecting", None)
                            }
                            _ => (-32603, "replacement unavailable", None),
                        };
                        Err(JSONRPCErrorError {
                            code,
                            data,
                            message: message.to_string(),
                        })
                    } else if recorded.method == "thread/list"
                        && params.is_some_and(|params| params["sortKey"] == "recency_at")
                        && std::mem::take(&mut reject_thread_list)
                    {
                        Err(JSONRPCErrorError {
                            code: -32603,
                            data: None,
                            message: "thread listing unavailable".to_string(),
                        })
                    } else if history_capabilities == HistoryCapabilities::LegacyOnly
                        && recorded.method == "thread/list"
                        && params.is_some_and(|params| params["sortKey"] == "recency_at")
                    {
                        Err(JSONRPCErrorError {
                            code: -32602,
                            data: None,
                            message: "unknown variant `recency_at`".to_string(),
                        })
                    } else if reject_dynamic_tools {
                        Err(JSONRPCErrorError {
                            code: -32602,
                            data: None,
                            message: "missing field `inputSchema`".to_string(),
                        })
                    } else if (legacy_history && requires_pagination)
                        || (history_capabilities == HistoryCapabilities::FirstTurnPageUnsupported
                            && recorded.method == "thread/turns/list")
                    {
                        let (code, message) = if history_capabilities
                            == HistoryCapabilities::LegacyOnlyUnsupportedVariant
                            && recorded.method == "thread/start"
                        {
                            (-32602, "unknown variant \"paginated\", expected \"legacy\"")
                        } else {
                            (-32601, "method not found")
                        };
                        Err(JSONRPCErrorError {
                            code,
                            data: None,
                            message: message.to_string(),
                        })
                    } else if reject_fork_hydration {
                        Err(JSONRPCErrorError {
                            code: -32603,
                            data: None,
                            message: "fork history hydration failed".to_string(),
                        })
                    } else {
                        let background = recorded.method == "thread/backgroundTerminals/list" && {
                            inventories += usize::from(inventories > 0);
                            matches!(inventories, 2 | 4)
                        };
                        let detach = recorded.method == "thread/unsubscribe";
                        let mut request = *request;
                        if (legacy_history
                            || history_capabilities
                                == HistoryCapabilities::FirstTurnPageUnsupported)
                            && let ClientRequest::ThreadStart { params, .. } = &mut request
                        {
                            params.history_mode = Some(ThreadHistoryMode::Legacy);
                        }
                        let advertise_paginated = history_capabilities
                            == HistoryCapabilities::FirstTurnPageUnsupported
                            && matches!(&request, ClientRequest::ThreadRead { params, .. } if !params.include_turns);
                        if let ClientRequest::ThreadList { params, .. } = &request
                            && let Some((root, started, release)) = blocked_thread_list.take()
                        {
                            assert_eq!(params.ancestor_thread_id, Some(root.to_string()));
                            assert_eq!(params.sort_direction, Some(SortDirection::Desc));
                            let _ = started.send(());
                            let _ = release.await;
                        }
                        let force_failure = matches!(
                            &request,
                            ClientRequest::ThreadSetName { params, .. }
                                if failed_thread_name == Some(params.name.as_str())
                        ) || matches!(
                            &request,
                            ClientRequest::ThreadFork { params, .. }
                                if params.cwd.as_deref().is_some_and(|cwd| cwd.ends_with("failure"))
                                    && { reject_detach = true; true }
                        ) || (detach && std::mem::take(&mut reject_detach));
                        if force_failure {
                            Err(JSONRPCErrorError {
                                code: -32603,
                                message: "forced thread/name/set failure".to_string(),
                                data: None,
                            })
                        } else {
                            let returning_thread = matches!(
                                &request,
                                ClientRequest::ThreadStart { .. }
                                    | ClientRequest::ThreadResume { .. }
                                    | ClientRequest::ThreadFork { .. }
                            ) || matches!(&request, ClientRequest::ThreadRead { params, .. } if params.include_turns);
                            let mut result = embedded.request(request).await?;
                            if history_capabilities == HistoryCapabilities::MissingDaybreakMetadata
                                && let Ok(value) = &mut result
                                && let Some(thread) = value
                                    .get_mut("thread")
                                    .and_then(serde_json::Value::as_object_mut)
                            {
                                thread.remove("daybreakEnabled");
                                thread.remove("daybreakProgramPropagationEnrolled");
                            }
                            if returning_thread
                                && let HistoryCapabilities::MismatchedThreadId(id) =
                                    history_capabilities
                                && let Ok(value) = &mut result
                            {
                                value["thread"]["id"] = serde_json::json!(id);
                            }
                            if advertise_paginated && let Ok(value) = &mut result {
                                value["thread"]["historyMode"] = serde_json::json!("paginated");
                            }
                            if background {
                                let terminal = r#"{"data":[{"itemId":"x","processId":"42","command":"sleep 60","cwd":"/"}],"nextCursor":null}"#;
                                result = Ok(serde_json::from_str(terminal)?);
                            }
                            result
                        }
                    };
                    let _ = response_tx.send(Ok(response));
                }
                codex_app_server_client::InProcessCommand::Notify {
                    notification,
                    response_tx,
                } => {
                    let result = embedded.notify(notification).await;
                    let _ = response_tx.send(result);
                }
                codex_app_server_client::InProcessCommand::ResolveServerRequest {
                    request_id,
                    result,
                    response_tx,
                } => {
                    request_sink
                        .lock()
                        .expect("request recorder lock")
                        .push(JSONRPCRequest {
                            id: request_id.clone(),
                            method: "server/request/response".to_string(),
                            params: Some(result.clone()),
                            trace: None,
                        });
                    let res = embedded.resolve_server_request(request_id, result).await;
                    let _ = response_tx.send(res);
                }
                codex_app_server_client::InProcessCommand::RejectServerRequest {
                    request_id,
                    error,
                    response_tx,
                } => {
                    request_sink
                        .lock()
                        .expect("request recorder lock")
                        .push(JSONRPCRequest {
                            id: request_id.clone(),
                            method: "server/request/error".to_string(),
                            params: Some(serde_json::to_value(&error)?),
                            trace: None,
                        });
                    let res = embedded.reject_server_request(request_id, error).await;
                    let _ = response_tx.send(res);
                }
                codex_app_server_client::InProcessCommand::Shutdown { response_tx } => {
                    let res = embedded.shutdown().await;
                    let _ = response_tx.send(res);
                    return Ok(());
                }
            }
        }
        embedded.shutdown().await?;
        Ok(())
    });

    Ok((
        AppServerSession::new(
            crate::backend_id::BackendId::new(),
            codex_app_server_client::AppServerClient::InProcess(client),
            thread_params_mode,
        )
        .with_local_codex_home(&config.codex_home),
        requests,
        proxy,
    ))
}

fn create_history_rollout(
    config: &Config,
    history_mode: ThreadHistoryMode,
    preview: &str,
) -> Result<ThreadId> {
    let create_rollout = match history_mode {
        ThreadHistoryMode::Legacy => create_fake_rollout,
        ThreadHistoryMode::Paginated => create_fake_paginated_rollout,
    };
    let thread_id = create_rollout(
        config.codex_home.as_path(),
        "2026-01-02T00-00-00",
        "2026-01-02T00:00:00Z",
        preview,
        Some(config.model_provider_id.as_str()),
        /*git_info*/ None,
    )
    .map_err(|err| color_eyre::eyre::eyre!("failed to create history rollout: {err}"))?;
    Ok(ThreadId::from_string(&thread_id)?)
}

pub(super) fn recorded_params(requests: &RecordedRequests, method: &str) -> Vec<serde_json::Value> {
    requests
        .lock()
        .expect("request recorder lock")
        .iter()
        .filter(|request| request.method == method)
        .map(|request| request.params.clone().unwrap_or(serde_json::Value::Null))
        .collect()
}

async fn make_history_test_app() -> Result<(Box<App>, tempfile::TempDir)> {
    let mut app = make_test_app().await;
    let codex_home = tempdir()?;
    app.config.codex_home = codex_home.path().to_path_buf().abs();
    app.config.sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
    Ok((app, codex_home))
}

#[tokio::test]
async fn fork_keeps_a_collapsed_question_draft_in_the_source_chat() -> Result<()> {
    let (mut app, _home) = make_history_test_app().await?;
    let source = create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "original")?;
    let mut server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    app.bind_test_backend(server.backend_id());
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let session = test_thread_session(source, app.config.cwd.to_path_buf());
    app.enqueue_primary_thread_session(session, vec![]).await?;
    let question = serde_json::from_value(serde_json::json!({
        "type": "agentMessage", "id": "question", "text": "Where?",
        "questions": [{"title": "Which region?"}]
    }))?;
    app.enqueue_thread_notification(source, turn_started_notification(source, "turn"))
        .await?;
    app.enqueue_thread_notification(source, completed_item(source, "turn", question))
        .await?;
    app.drain_active_thread_events(&mut tui).await?;
    let expand = KeyEvent::new(KeyCode::Up, KeyModifiers::ALT);
    app.thread_ledger.current_mut().chat_widget.handle_key_event(expand);
    app.thread_ledger.current_mut().chat_widget.handle_paste("Northern Europe".into());
    app.thread_ledger.current_mut().chat_widget
        .handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT));
    assert!(app.thread_ledger.current_mut().chat_widget.composer_is_empty());

    Box::pin(app.handle_event(
        &mut tui,
        &mut server,
        AppEvent::ForkCurrentSession { name: None },
    ))
    .await?;
    assert_ne!(app.thread_ledger.current_mut().chat_widget.thread_id(), Some(source));
    assert!(!app.thread_ledger.current_mut().chat_widget.needs_question_answer_history());
    Box::pin(app.select_agents_overview_thread(&mut tui, &mut server, source)).await?;
    app.thread_ledger.current_mut().chat_widget.handle_key_event(expand);
    let popup = render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80);
    assert_eq!(popup.matches("Northern Europe").count(), 1, "{popup}");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn oss_daemon_resume_rejects_a_loaded_thread_using_another_provider() -> Result<()> {
    use crate::app_server_session::ResumeModelSettings;

    let (app, _home) = make_history_test_app().await?;
    let (mut server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    let id = create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "saved thread")?;
    let loaded = server
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            id,
            ResumeModelSettings::RestoreFromThread,
        )
        .await?;
    assert_eq!(loaded.session.model_provider_id, "openai");

    // Keep the first subscription alive while an OSS launch requests a different provider.
    let mut oss = server.request_view();
    oss.model_provider_override = Some("ollama".into());
    let error = oss
        .resume_thread_with_permission_overrides(
            &app.local_settings,
            app.config.clone(),
            id,
            ResumeModelSettings::Launch {
                model: Some("local-model".into()),
                effort: None,
            },
            crate::resume_permissions::ResumePermissions::PRESET,
        )
        .await
        .expect_err("the OSS launch must reject the loaded OpenAI thread");
    let message = error.to_string();
    assert!(
        message.contains("ollama") && message.contains("openai"),
        "{message}"
    );
    assert!(recorded_params(&requests, "thread/settings/update").is_empty());
    assert!(recorded_params(&requests, "turn/start").is_empty());

    // Resuming without a launch override still restores the existing thread.
    let restored = oss
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            id,
            ResumeModelSettings::RestoreFromThread,
        )
        .await?;
    assert_eq!(restored.session.model_provider_id, "openai");
    drop(oss);
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn approve_for_me_updates_only_the_initially_resumed_thread() -> Result<()> {
    use crate::resume_permissions::ResumePermissions;

    let (mut app, _home) = make_history_test_app().await?;
    let home = app.config.codex_home.clone();
    let cwd = app.config.cwd.clone();
    let requirements = home.join("requirements.toml");
    let loader = LoaderOverrides {
        system_requirements_path: Some(requirements.to_path_buf()),
        ..LoaderOverrides::without_managed_config_for_tests()
    };
    let extra = home.join("extra");
    std::fs::create_dir_all(extra.join(".git"))?;
    app_test_support::MockResponsesConfig::new("http://127.0.0.1:9")
        .with_root_config("project_doc_max_bytes = 0")
        .with_extra_config(&format!(
            "[windows]\nsandbox = 'elevated'\n[sandbox_workspace_write]\nwritable_roots = ['{}']",
            extra.display()
        ))
        .write(&home)?;
    app.config = app.rebuild_config_for_cwd(cwd.to_path_buf()).await?;
    let mut server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let first = create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "first")?;
    let local = app.local_settings.clone();
    let model = app.resume_model_settings(&app.config);
    let loaded = server
        .resume_thread(&local, app.config.clone(), first, model.clone())
        .await?;
    let permissions = |s: &ThreadSessionState| {
        (
            s.approval_policy,
            s.approvals_reviewer,
            s.permission_profile
                .legacy_sandbox_policy_label(cwd.as_path()),
        )
    };
    let defaults = permissions(&loaded.session);

    let mut preset = codex_utils_cli::CliConfigOverrides::default();
    codex_utils_cli::SharedCliOptions {
        auto_review: true,
        ..Default::default()
    }
    .take_auto_review_config_overrides(&mut preset);
    let builder = crate::legacy_core::config::ConfigBuilder::default()
        .codex_home(home.to_path_buf())
        .fallback_cwd(Some(cwd.to_path_buf()))
        .loader_overrides(loader.clone())
        .cli_overrides(preset.parse_overrides().unwrap());
    let overrides = ResumePermissions::PRESET;
    let resume = async |server: &mut AppServerSession, config| {
        server
            .resume_thread_with_permission_overrides(
                &local,
                config,
                first,
                model.clone(),
                overrides,
            )
            .await
    };

    // Loaded threads need a settings update, not just resume overrides.
    let scoped = builder.clone().build().await?;
    let other_workspace = builder
        .clone()
        .harness_overrides(crate::legacy_core::config::ConfigOverrides {
            default_permissions: Some(":workspace".into()),
            additional_writable_roots: vec![extra.to_path_buf(), home.to_path_buf()],
            ..Default::default()
        })
        .build()
        .await?;
    assert!(resume(&mut server, other_workspace).await.is_err());
    server.thread_settings_update_supported = false;
    assert!(resume(&mut server, scoped.clone()).await.is_err());
    server.thread_settings_update_supported = true;
    let resumed = resume(&mut server, scoped).await?;
    assert_eq!(
        permissions(&resumed.session),
        (
            AskForApproval::OnRequest,
            ApprovalsReviewer::AutoReview,
            "workspace-write"
        )
    );
    app.enqueue_primary_thread_session(resumed.session, resumed.turns)
        .await?;

    // Neither restriction is visible in the loaded thread's sandbox summary.
    for rule in [
        "[permissions.network]\ndenied_domains = ['blocked.test']",
        "[permissions.filesystem]\ndeny_read = ['private']",
    ] {
        std::fs::write(&requirements, rule)?;
        let restricted = builder.clone().build().await?;
        assert!(resume(&mut server, restricted).await.is_err(), "{rule}");
    }

    let mut tui = crate::tui::test_support::make_test_tui()?;
    app.start_fresh_session(
        &mut tui,
        &mut server,
        FreshSessionStart::PreserveCurrentView(None),
        /*initial_user_message*/ None,
        /*new_thread_name*/ None,
    )
    .await;
    let fresh = app.root_session().await.unwrap();
    assert_eq!(permissions(&fresh), defaults);
    let other = create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "other")?;
    let other = server
        .resume_thread(&local, app.config.clone(), other, model.clone())
        .await?;
    assert_eq!(permissions(&other.session), defaults);
    server.shutdown().await?;

    // A cold load applies the read denial. Inspect the live policy, not the wire summary.
    #[cfg(unix)]
    {
        let mut server = Box::pin(crate::start_app_server_for_picker(
            crate::backend_id::BackendId::new(),
            &app.config,
            &crate::AppServerTarget::Embedded,
            Vec::new(),
            loader,
            Arc::new(EnvironmentManager::default_for_tests()),
        ))
        .await?;
        resume(&mut server, builder.build().await?).await?;
        let live = server.live_thread_permissions(first).await?.unwrap();
        let policy = live.profile.file_system_sandbox_policy();
        assert!(!policy.can_read_local_path_with_cwd(&home.join("private"), cwd.as_path()));
        assert!(policy.can_read_local_path_with_cwd(&home.join("public"), cwd.as_path()));
        server.shutdown().await?;
    }
    Ok(())
}


#[tokio::test]
async fn read_only_history_hides_the_statusline_until_interactive_resume() -> Result<()> {
    let (mut app, _codex_home) = make_history_test_app().await?;
    let thread_id = create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "saved prompt")?;
    app.config
        .permissions
        .set_permission_profile(PermissionProfile::read_only())?;
    let mut server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    app.thread_ledger.current_mut().chat_widget.setup_status_line(
        vec![crate::bottom_pane::StatusLineItem::SessionId],
        /*use_theme_colors*/ false,
    );

    app.enqueue_primary_thread_session(
        test_thread_session(thread_id, app.config.cwd.to_path_buf()),
        Vec::new(),
    )
    .await?;
    assert!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 100).contains(&thread_id.to_string()));

    let (view, _) = server
        .read_thread_for_viewing(&app.config, &app.local_settings, thread_id)
        .await?;
    app.enqueue_primary_thread_session(view.session, view.turns)
        .await?;
    assert!(app.thread_ledger.current_mut().chat_widget.statusline_state().is_none());
    assert!(app.terminal_resume_candidate().await.is_none());
    let footer = render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 100);
    insta::assert_snapshot!(footer, @r"
    › Ask Codex to do anything

      ? for shortcuts
    ");

    for window in [Some(100_000), None] {
        app.thread_ledger.current_mut().chat_widget.handle_server_notification(
            token_usage_notification(thread_id, "turn-1", window),
            /*replay_kind*/ None,
        );
        assert_eq!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 100), footer);
    }

    let live = server
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            thread_id,
            app.resume_model_settings(&app.config),
        )
        .await?;
    assert_eq!(
        live.session.permission_profile,
        PermissionProfile::read_only()
    );
    app.enqueue_primary_thread_session(live.session, live.turns)
        .await?;
    assert!(app.thread_ledger.current_mut().chat_widget.statusline_state().is_some());
    assert_eq!(
        app.terminal_resume_candidate().await.unwrap().0.thread_id,
        thread_id
    );
    let footer = render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 100);
    assert!(footer.contains(&thread_id.to_string()), "{footer}");
    app.thread_ledger.current_mut().chat_widget
        .setup_status_line(Vec::new(), /*use_theme_colors*/ false);
    app.thread_ledger.current_mut().chat_widget.handle_server_notification(
        token_usage_notification(thread_id, "turn-2", /*model_context_window*/ None),
        /*replay_kind*/ None,
    );
    assert!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 100).contains("10 used"));
    server.shutdown().await?;
    Ok(())
}




#[tokio::test]
async fn delete_current_thread_navigates_only_after_success() -> Result<()> {
    for target in [AppServerTarget::Embedded] {
        let (mut app, _codex_home) = make_history_test_app().await?;
        let thread_id =
            create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "delete me")?;
        let (mut server, requests, proxy) = start_recording_app_server(
            &app.config,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
        )
        .await?;
        app.app_server_target = target;
        let mut tui = crate::tui::test_support::make_test_tui()?;
        let missing_id = ThreadId::new();
        app.bind_thread_view(Some(missing_id));
        app.thread_ledger.current_mut().chat_widget.insert_str("Retained on failure");
        assert_matches!(
            app.delete_current_thread(&mut tui, &mut server).await?,
            AppRunControl::Continue
        );
        assert_eq!(app.active_thread_id(), Some(missing_id));
        assert_eq!(
            app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(),
            "Retained on failure"
        );
        assert!(!app.agents_overview_has_focus());

        let resumed = server
            .resume_thread(
                &app.local_settings,
                app.config.clone(),
                thread_id,
                crate::app_server_session::ResumeModelSettings::RestoreFromThread,
            )
            .await?;
        app.bind_thread_view(Some(thread_id));
        app.enqueue_primary_thread_session(resumed.session.clone(), resumed.turns)
            .await?;
        app.thread_ledger.current_mut().chat_widget.handle_thread_session(resumed.session);
        let mut side_config = app.config.clone();
        side_config.ephemeral = true;
        let side = server
            .fork_side_thread(
                &app.local_settings,
                side_config.clone(),
                /*parent_permissions*/ None,
                thread_id,
                /*selected_profile*/ None,
                crate::app_server_session::SideChatStorage::Temporary,
            )
            .await?;
        let side_id = side.session.thread_id;
        app.thread_ledger
            .side_threads
            .insert(side_id, SideThreadState::new(thread_id));
        let unrelated_side = ThreadId::new();
        app.thread_ledger
            .side_threads
            .insert(unrelated_side, SideThreadState::new(ThreadId::new()));
        // The recording proxy rejects the next unsubscribe after a failed fork.
        side_config.cwd = side_config.cwd.join("failure");
        assert!(
            server
                .fork_thread_for_directory_change(
                    &app.local_settings,
                    side_config,
                    thread_id,
                    /*selected_profile*/ None,
                )
                .await
                .is_err()
        );
        assert_matches!(
            app.delete_current_thread(&mut tui, &mut server).await?,
            AppRunControl::Continue
        );
        assert_eq!(app.active_thread_id(), Some(thread_id));
        assert!(app.thread_ledger.side_threads.contains_key(&side_id));
        assert!(!app.agents_overview_has_focus());
        assert_eq!(recorded_params(&requests, "thread/delete").len(), 1);
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        app.app_event_tx = AppEventSender::new(tx);
        let control =
            Box::pin(app.handle_event(&mut tui, &mut server, AppEvent::DeleteCurrentThread))
                .await?;
        assert!(
            server
                .thread_read(thread_id, /*include_turns*/ false)
                .await
                .is_err()
        );
        assert_matches!(control, AppRunControl::Continue);
        assert_eq!(
            app.thread_ledger.side_threads.keys().copied().collect::<Vec<_>>(),
            vec![unrelated_side]
        );
        assert_eq!(
            recorded_params(&requests, "thread/unsubscribe"),
            vec![serde_json::json!({"threadId": side_id.to_string()}); 2]
        );
        loop {
            let event = tokio::time::timeout(Duration::from_secs(/*secs*/ 5), events.recv())
                .await?
                .expect("command center refresh");
            let refreshed = matches!(&event, AppEvent::AgentsOverviewThreadsLoaded { .. });
            Box::pin(app.handle_event(&mut tui, &mut server, event)).await?;
            if refreshed {
                break;
            }
        }
        assert_eq!(
            (
                app.active_thread_id(),
                app.thread_ledger.current_mut().root_thread_id(),
                app.thread_ledger.current_mut().chat_widget.thread_id()
            ),
            (None, None, None)
        );
        assert!(app.thread_ledger.current_mut().chat_widget.composer_is_empty());
        assert!(app.agents_overview_has_focus());
        assert_eq!(
            recorded_params(&requests, "thread/delete"),
            vec![
                serde_json::json!({"threadId": missing_id.to_string(), "savedSideChatIds": null}),
                serde_json::json!({"threadId": thread_id.to_string(), "savedSideChatIds": null}),
            ]
        );
        server.shutdown().await?;
        proxy.await??;
    }
    Ok(())
}

#[tokio::test]
async fn external_transport_registers_dynamic_tools_and_finds_task_mentions() -> Result<()> {
    let (app, _codex_home) = make_history_test_app().await?;
    let (mut app_server, requests, proxy) = Box::pin(start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    ))
    .await?;

    let started = app_server.start_thread(&app.config).await?;
    assert!(started.task_tools_available);
    assert!(app_server.task_tools_available(started.session.thread_id));
    let startup = crate::app_server_session::start_thread_with_request_handle(
        app_server.request_handle(),
        &app.local_settings,
        app.config.clone(),
        crate::app_server_session::ThreadParamsMode::Embedded,
        /*remote_cwd_override*/ None,
        app_server.thread_tool_transport(),
        crate::app_server_session::StartupLaunchChoices::default(),
    )
    .await?;
    assert!(startup.task_tools_available);

    let starts = recorded_params(&requests, "thread/start");
    assert_eq!(starts.len(), 2);
    for params in starts {
        assert_eq!(params["dynamicTools"][0]["type"], "namespace");
        assert_eq!(params["dynamicTools"][0]["name"], "codex_tui");
        assert_eq!(
            params["dynamicTools"][0]["tools"].as_array().map(Vec::len),
            Some(6)
        );
        assert!(
            params["dynamicTools"][0]["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().all(|tool| {
                    tool["deferLoading"] == true
                        && !crate::dynamic_tools::DELEGATION_TOOLS
                            .contains(&tool["name"].as_str().unwrap_or_default())
                }))
        );
    }
    let target_id = started.session.thread_id;
    app_server
        .thread_inject_items(target_id, vec![side_conversation_boundary()])
        .await?;
    codex_rollout::state_db::try_init(&app.config)
        .await
        .map_err(|err| color_eyre::eyre::eyre!("{err:#}"))?
        .set_thread_preview_if_empty(target_id, "Review database migration")
        .await
        .expect("seed searchable thread preview");
    app_server.shutdown().await?;
    proxy.await??;
    let (mut restarted_app_server, _restarted_requests, restarted_proxy) =
        Box::pin(start_recording_app_server(
            &app.config,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
        ))
        .await?;
    let resumed = Box::pin(restarted_app_server.resume_thread(
        &app.local_settings,
        app.config.clone(),
        target_id,
        crate::app_server_session::ResumeModelSettings::RestoreFromThread,
    ))
    .await?;
    assert!(resumed.task_tools_available);
    assert!(restarted_app_server.task_tools_available(target_id));
    let forked = Box::pin(restarted_app_server.fork_thread(
        &app.local_settings,
        app.config.clone(),
        target_id,
    ))
    .await?;
    assert!(forked.task_tools_available);
    assert!(restarted_app_server.task_tools_available(forked.session.thread_id));
    restarted_app_server
        .thread_set_name(target_id, "Bluebird".to_string())
        .await?;
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();

    let handle = restarted_app_server.request_handle();
    restarted_app_server.task_search.spawn(
        vec![handle],
        Arc::downgrade(&app.backend_registry.cloud_task_epoch),
        "bbd".to_string(),
        startup.session.thread_id,
        app.config.cwd.to_path_buf(),
        crate::app_event_sender::AppEventSender::new(sender),
    );

    let event = tokio::time::timeout(Duration::from_secs(/*secs*/ 5), events.recv())
        .await?
        .expect("expected task search results");
    let AppEvent::TaskSearchResult { matches, .. } = event else {
        panic!("expected task search results");
    };
    assert!(
        matches
            .iter()
            .any(|task| task.thread_id == target_id.to_string() && task.title == "Bluebird"),
        "expected created task in {matches:?}"
    );

    restarted_app_server.shutdown().await?;
    restarted_proxy.await??;
    Ok(())
}

#[tokio::test]
async fn embedded_archive_completes_after_opening_command_center() -> Result<()> {
    let (mut app, _codex_home) = make_history_test_app().await?;
    let thread_id = create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "archive me")?;
    let mut server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let (_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    app.bind_thread_view(Some(thread_id));
    Box::pin(app.archive_current_thread(&mut tui, &mut server)).await?;
    assert!(app.agents_overview_has_focus());
    assert_matches!(
        app.saved_openings.next_event(&mut events).await,
        Some(AppEvent::ArchiveFinished { thread_id: id, result: Ok(()), .. }) if id == thread_id
    );
    server.shutdown().await?;
    Ok(())
}





#[tokio::test]
async fn archive_current_thread_returns_to_agents() -> Result<()> {
    for (target, attachment, side_exists) in [AppServerTarget::Embedded]
        .into_iter()
        .flat_map(|target| {
            [
                (ThreadEventAttachment::Live, true),
                (ThreadEventAttachment::ReplayOnly, true),
                (ThreadEventAttachment::ReplayOnly, false),
            ]
            .map(|(attachment, side_exists)| (target.clone(), attachment, side_exists))
        })
    {
        let (mut app, _codex_home) = make_history_test_app().await?;
        let thread_id =
            create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "archive me")?;
        let (mut server, requests, proxy) = start_recording_app_server(
            &app.config,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
        )
        .await?;
        let resumed = server
            .resume_thread(
                &app.local_settings,
                app.config.clone(),
                thread_id,
                crate::app_server_session::ResumeModelSettings::RestoreFromThread,
            )
            .await?;
        let side_id = if side_exists {
            let mut side_config = app.config.clone();
            side_config.ephemeral = true;
            server
                .fork_side_thread(
                    &app.local_settings,
                    side_config,
                    /*parent_permissions*/ None,
                    thread_id,
                    /*selected_profile*/ None,
                    crate::app_server_session::SideChatStorage::Temporary,
                )
                .await?
                .session
                .thread_id
        } else {
            // The saved side transcript outlived its ephemeral server thread.
            ThreadId::new()
        };
        if attachment == ThreadEventAttachment::ReplayOnly {
            app.ensure_thread_channel(side_id).mark_replay_only();
        }
        app.thread_ledger
            .side_threads
            .insert(side_id, SideThreadState::new(thread_id));
        app.app_server_target = target;
        app.enqueue_primary_thread_session(resumed.session.clone(), resumed.turns)
            .await?;
        app.thread_ledger.current_mut().chat_widget.handle_thread_session(resumed.session);
        app.thread_ledger.current_mut().chat_widget.insert_str("Unsent archived draft");
        let mut tui = crate::tui::test_support::make_test_tui()?;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        app.app_event_tx = AppEventSender::new(tx);

        assert_matches!(
            Box::pin(app.handle_event(&mut tui, &mut server, AppEvent::ArchiveCurrentThread))
                .await?,
            AppRunControl::Continue
        );
        let mut archived = false;
        let mut refreshed = false;
        while !archived || !refreshed {
            let event = tokio::time::timeout(
                Duration::from_secs(/*secs*/ 5),
                app.saved_openings.next_event(&mut events),
            )
            .await?
            .expect("expected archive completion and command center refresh");
            match &event {
                AppEvent::ArchiveFinished { result, .. } => {
                    assert_eq!(*result, Ok(()));
                    archived = true;
                }
                AppEvent::AgentsOverviewThreadsLoaded { .. } => refreshed = true,
                _ => {}
            }
            Box::pin(app.handle_event(&mut tui, &mut server, event)).await?;
        }
        assert!(
            app.agents_overview
                .initialized
                .contains(&server.backend_id())
        );
        assert_eq!(
            (
                app.active_thread_id(),
                app.thread_ledger.current_mut().root_thread_id(),
                app.thread_ledger.current_mut().chat_widget.thread_id()
            ),
            (None, None, None)
        );
        assert!(!app.threads.overview.threads.contains_key(&thread_id));
        assert!(app.thread_ledger.channels.is_empty());
        assert!(app.thread_ledger.side_threads.is_empty());
        assert_eq!(
            recorded_params(&requests, "thread/unsubscribe"),
            vec![serde_json::json!({"threadId": side_id.to_string()})]
        );
        assert_eq!(
            recorded_params(&requests, "turn/interrupt"),
            vec![serde_json::json!({"threadId": side_id.to_string(), "turnId": ""})]
        );
        assert!(app.thread_ledger.current_mut().chat_widget.composer_is_empty());
        assert_eq!(
            recorded_params(&requests, "thread/archive"),
            vec![serde_json::json!({"threadId": thread_id.to_string()})]
        );
        assert!(app.agents_overview_has_focus());
        server.shutdown().await?;
        proxy.await??;
    }
    Ok(())
}

#[tokio::test]
async fn local_daemon_registers_approval_gated_mcp_tools_for_both_start_paths() -> Result<()> {
    boxed_future!(local_daemon_registers_approval_gated_mcp_tools_for_both_start_paths_scenario())
        .await
}

async fn local_daemon_registers_approval_gated_mcp_tools_for_both_start_paths_scenario()
-> Result<()> {
    let (mut app, mut events, _ops) = Box::pin(make_test_app_with_channels()).await;
    // Invalid optional worktree settings must preserve both daemon start paths.
    let codex_home = tempdir()?;
    app.config.codex_home = codex_home.path().to_path_buf().abs();
    app.config.sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
    std::fs::write(
        codex_home.path().join("config.toml"),
        "web_search = \"disabled\"\n[desktop]\ngit-worktree-root = 'relative'\n",
    )?;
    // Keep the large lifecycle futures off the Windows test thread's stack.
    let (mut app_server, mut requests, mut proxy) = Box::pin(start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    ))
    .await?;
    let sender = app.app_event_tx.for_backend(app_server.backend_id());
    app.backend_registry.cloud_task_routing = sender.cloud_task_routing.clone();
    Box::pin(app_server.start_dynamic_tool_mcp(
        app.config.clone(),
        /*source_config*/ Default::default(),
        /*workspace_enabled*/ false,
        sender,
        app.dynamic_tool_status_updates.clone(),
    ))
    .await?;

    let started = Box::pin(app_server.start_thread(&app.config)).await?;
    let thread_id = started.session.thread_id;
    assert!(started.task_tools_available);
    assert!(app_server.task_tools_available(thread_id));
    let startup = crate::app_server_session::start_thread_with_request_handle(
        app_server.request_handle(),
        &app.local_settings,
        app.config.clone(),
        crate::app_server_session::ThreadParamsMode::Embedded,
        /*remote_cwd_override*/ None,
        app_server.thread_tool_transport(),
        crate::app_server_session::StartupLaunchChoices::default(),
    )
    .await?;
    assert!(startup.task_tools_available);

    let inventory: codex_app_server_protocol::ListMcpServerStatusResponse = app_server
        .request_handle()
        .request_typed(ClientRequest::McpServerStatusList {
            request_id: AppServerRequestId::String("tui-tool-inventory".to_string()),
            params: codex_app_server_protocol::ListMcpServerStatusParams {
                connector_id: None,
                environment_id: None,
                server_name: None,
                cursor: None,
                limit: None,
                detail: Some(codex_app_server_protocol::McpServerStatusDetail::ToolsAndAuthOnly),
                thread_id: Some(thread_id.to_string()),
            },
        })
        .await?;
    let tools = &inventory
        .data
        .iter()
        .find(|server| server.name == "codex_tui")
        .expect("local daemon must connect to the TUI MCP server")
        .tools;
    assert_eq!(tools.len(), 9);
    for tool in crate::dynamic_tools::DELEGATION_TOOLS {
        assert!(tools.contains_key(tool));
    }
    assert!(
        !tools["create_thread"]
            .input_schema
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|properties| properties.contains_key("permissions"))
    );

    let starts = recorded_params(&requests, "thread/start");
    assert_eq!(starts.len(), 2);
    for params in &starts {
        assert_eq!(params["dynamicTools"], serde_json::Value::Null);
        assert_eq!(params["config"].get("web_search"), None);
        let server = &params["config"]["mcp_servers.codex_tui"];
        assert!(
            server["url"]
                .as_str()
                .is_some_and(|url| url.starts_with("http://127.0.0.1:"))
        );
        assert!(
            server["http_headers"]["Authorization"]
                .as_str()
                .is_some_and(|header| header.starts_with("Bearer "))
        );
        assert_eq!(server["default_tools_approval_mode"], "approve");
        for tool in crate::dynamic_tools::DELEGATION_TOOLS {
            assert_eq!(server["tools"][tool]["approval_mode"], "prompt");
        }
    }

    let server_config =
        |params: &serde_json::Value| params["config"]["mcp_servers.codex_tui"].clone();
    let token = |params: &serde_json::Value| {
        server_config(params)["http_headers"]["Authorization"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(token(&starts[0]) != token(&starts[1]));
    let mcp_url = starts[0]["config"]["mcp_servers.codex_tui"]["url"]
        .as_str()
        .expect("MCP server URL");
    let unauthorized = codex_http_client::HttpClientBuilder::new()
        .build_direct()?
        .post(mcp_url)
        .send()
        .await?;
    assert_eq!(unauthorized.status().as_u16(), 401);

    app.config
        .web_search_mode
        .set(codex_protocol::config_types::WebSearchMode::Disabled)?;
    let delegation_source = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Legacy,
        "Approved task source",
    )?;
    Box::pin(app_server.resume_thread(
        &app.local_settings,
        app.config.clone(),
        delegation_source,
        crate::app_server_session::ResumeModelSettings::RestoreFromThread,
    ))
    .await?;
    let resumed = recorded_params(&requests, "thread/resume")
        .pop()
        .expect("resumed task request");
    assert!(token(&resumed) != token(&starts[0]));
    let mut attachment = app_server.attachment_view(delegation_source);
    Box::pin(attachment.resume_thread(
        &app.local_settings,
        app.config.clone(),
        delegation_source,
        crate::app_server_session::ResumeModelSettings::PreserveExistingThread,
    ))
    .await?;
    let reattached = recorded_params(&requests, "thread/resume")
        .pop()
        .expect("reattached task request");
    assert!(server_config(&reattached) == server_config(&resumed));
    Box::pin(app_server.fork_thread(&app.local_settings, app.config.clone(), delegation_source))
        .await?;
    let forked = recorded_params(&requests, "thread/fork")
        .pop()
        .expect("forked task request");
    assert!(token(&forked) != token(&resumed));
    let authorization = token(&resumed);
    let client = codex_http_client::HttpClientBuilder::new().build_direct()?;
    let call_as = |id: u32, caller: ThreadId, tool: &'static str, arguments: serde_json::Value| {
        client
            .post(mcp_url)
            .header("Authorization", &authorization)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("MCP-Method", "tools/call")
            .header("MCP-Name", tool)
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": tool,
                    "arguments": arguments,
                    "_meta": {
                        "threadId": caller,
                        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientCapabilities": {}
                    }
                }
            }))
    };
    // The credential belongs to delegation_source. Claiming the other legitimate
    // local caller in MCP metadata must fail before the app looks up its grants.
    let forged = call_as(
        4,
        thread_id,
        "read_thread",
        serde_json::json!({"threadId": startup.session.thread_id}),
    )
    .send()
    .await?
    .text()
    .await?;
    assert!(forged.contains("Unverified task caller"), "{forged}");
    let call_tool = |id, tool, arguments| call_as(id, delegation_source, tool, arguments);
    let valid = call_tool(5, "read_thread", serde_json::json!({"threadId": thread_id}))
        .send()
        .await?
        .text()
        .await?;
    assert!(valid.contains("schemaVersion"), "{valid}");
    // The UI loop isn't draining events (as when an external editor has focus).
    // A local-only read must not enqueue a Cloud lookup and wait for its timeout.
    assert!(
        !std::iter::from_fn(|| events.try_recv().ok())
            .any(|event| matches!(event, AppEvent::ResolveCloudTaskRead { .. }))
    );
    let transport = app_server.thread_tool_transport();
    let crate::dynamic_tools_mcp::ThreadToolTransport::Mcp(tool_server) = &transport else {
        panic!("expected the daemon task-tool bridge");
    };
    tool_server.suspend();
    let paused = call_tool(0, "list_threads", serde_json::json!({}))
        .send()
        .await?
        .text()
        .await?;
    assert!(
        paused.contains("TUI is reconnecting; tool was not sent"),
        "{paused}"
    );
    let (replacement, replacement_requests, replacement_proxy) =
        Box::pin(start_recording_app_server(
            &app.config,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
        ))
        .await?;
    let (new_tx, new_rx) = mpsc::unbounded_channel();
    let new_sender = AppEventSender::new(new_tx);
    drop(events);
    let mut events = new_rx;
    assert!(app.app_event_tx.channel().is_closed());
    tool_server.reconnect(replacement.request_handle(), new_sender);
    let previous = std::mem::replace(
        &mut app_server,
        replacement.with_thread_tool_transport(transport),
    );
    previous.shutdown().await?;
    proxy.await??;
    requests = replacement_requests;
    proxy = replacement_proxy;
    // The same MCP URL and credentials now use the new connection and event receiver.
    let response = call_tool(1, "list_threads", serde_json::json!({}))
        .send()
        .await?;
    let status = response.status();
    let response = response.text().await?;
    assert!(status.is_success(), "{status}: {response}");
    assert!(response.contains("threads"), "{response}");

    let mut creation = tokio::spawn(
        call_tool(
            2,
            "create_thread",
            serde_json::json!({"prompt": "Start an approved task"}),
        )
        .send(),
    );
    let registration = tokio::select! {
        event = events.recv() => event.expect("approved MCP task must register before starting"),
        response = &mut creation => {
            let response = response??;
            panic!("MCP task creation completed without registration: {}", response.text().await?);
        }
        _ = tokio::time::sleep(std::time::Duration::from_secs(/*secs*/ 5)) => {
            panic!("timed out waiting for MCP task registration");
        }
    };
    let AppEvent::DynamicToolThreadStarted {
        backend_id: _,
        thread,
        task_tools_available,
        registered,
    } = registration
    else {
        panic!("expected the MCP-created task to register")
    };
    let child_thread_id = ThreadId::from_string(&thread.id)?;
    assert!(task_tools_available);
    assert!(registered.send(()).is_ok());
    let created = creation.await??;
    assert!(created.status().is_success());
    assert!(created.text().await?.contains(&child_thread_id.to_string()));
    let child = recorded_params(&requests, "thread/start")
        .pop()
        .expect("MCP child thread/start request");
    assert_eq!(child["dynamicTools"], serde_json::Value::Null);
    assert!(child["config"]["web_search"].is_null());
    assert!(token(&child) != authorization);
    // Fork another task: this synthetic MCP call has no active turn to cut before.
    let fork_source =
        create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "Task to fork")?;
    let forked = tokio::spawn(
        call_tool(
            3,
            "fork_thread",
            serde_json::json!({"threadId": fork_source}),
        )
        .send(),
    );
    let mut registered_ids = Vec::new();
    let mut tui = crate::tui::test_support::make_test_tui()?;
    for _ in 0..2 {
        let registration = tokio::time::timeout(Duration::from_secs(/*secs*/ 5), events.recv())
            .await?
            .expect("fork registration event");
        let AppEvent::DynamicToolThreadStarted { thread, .. } = &registration else {
            panic!("expected the MCP fork to register")
        };
        let forked_thread_id = ThreadId::from_string(&thread.id)?;
        let expected_thread = thread.clone();
        if registered_ids.is_empty() {
            assert!(recorded_params(&requests, "thread/fork").is_empty());
        }
        Box::pin(app.handle_event(&mut tui, &mut app_server, registration)).await?;
        assert_eq!(
            app.threads.overview.threads[&forked_thread_id],
            Some(expected_thread)
        );
        registered_ids.push(forked_thread_id);
    }
    assert_eq!(registered_ids[0], fork_source);
    let forked_thread_id = registered_ids[1];
    let forked = forked.await??;
    assert!(forked.status().is_success());
    assert!(forked.text().await?.contains(&forked_thread_id.to_string()));
    let forked = recorded_params(&requests, "thread/fork")
        .pop()
        .expect("MCP-created fork request");
    assert!(token(&forked) != authorization && token(&forked) != token(&child));

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn local_mcp_respects_configured_servers_and_managed_requirements() -> Result<()> {
    for name_taken in [false, true] {
        let (app, codex_home) = make_history_test_app().await?;
        if name_taken {
            std::fs::write(
                codex_home.path().join("config.toml"),
                "[mcp_servers.codex_tui]\ncommand = 'user-helper'\nenabled = false",
            )?;
        }
        let requirements_path = codex_home.path().join("requirements.toml");
        std::fs::write(&requirements_path, "[mcp_servers]")?;
        let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
            &app.config,
            HistoryCapabilities::Current,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
            crate::app_server_session::ThreadParamsMode::Embedded,
            LoaderOverrides {
                system_requirements_path: Some(requirements_path),
                ..LoaderOverrides::without_managed_config_for_tests()
            },
        )
        .await?;
        let result = app_server
            .start_dynamic_tool_mcp(
                app.config.clone(),
                /*source_config*/ Default::default(),
                /*workspace_enabled*/ false,
                app.app_event_tx.clone(),
                app.dynamic_tool_status_updates.clone(),
            )
            .await;
        assert_eq!(
            result.err().map(|err| err.kind()),
            name_taken.then_some(std::io::ErrorKind::AlreadyExists)
        );
        let started = app_server.start_thread(&app.config).await?;
        let start = recorded_params(&requests, "thread/start")
            .pop()
            .expect("task start");
        if !name_taken {
            assert!(start["dynamicTools"].is_null());
            assert!(start["config"]["mcp_servers.codex_tui"].is_object());
        } else {
            assert_eq!(
                start["dynamicTools"][0]["tools"].as_array().map(Vec::len),
                Some(6)
            );
            assert!(start["config"]["mcp_servers.codex_tui"].is_null());
        }
        let inventory = crate::app::background_requests::fetch_all_mcp_server_statuses(
            app_server.request_handle(),
            codex_app_server_protocol::McpServerStatusDetail::ToolsAndAuthOnly,
            Some(started.session.thread_id),
        )
        .await?;
        assert!(
            !inventory
                .iter()
                .any(|server| server.name == "codex_tui" && !server.tools.is_empty())
        );
        app_server.shutdown().await?;
        proxy.await??;
    }
    Ok(())
}

#[tokio::test]
async fn older_external_server_starts_without_unsupported_dynamic_tools_or_history() -> Result<()> {
    let (app, _codex_home) = make_history_test_app().await?;
    let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
        &app.config,
        HistoryCapabilities::LegacyDynamicToolsAndHistory,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::default(),
    )
    .await?;

    let started = app_server.start_thread(&app.config).await?;
    assert!(!started.task_tools_available);
    assert!(!app_server.task_tools_available(started.session.thread_id));
    let startup = crate::app_server_session::start_thread_with_request_handle(
        app_server.request_handle(),
        &app.local_settings,
        app.config.clone(),
        crate::app_server_session::ThreadParamsMode::Embedded,
        /*remote_cwd_override*/ None,
        app_server.thread_tool_transport(),
        crate::app_server_session::StartupLaunchChoices::default(),
    )
    .await?;
    assert!(!startup.task_tools_available);

    let starts = recorded_params(&requests, "thread/start");
    assert_eq!(starts.len(), 6);
    const ATTEMPTS_PER_START: usize = 3;
    for attempts in starts.as_chunks::<ATTEMPTS_PER_START>().0 {
        assert_eq!(attempts[0]["dynamicTools"][0]["type"], "namespace");
        assert_eq!(attempts[0]["historyMode"], "paginated");
        assert_eq!(attempts[1]["dynamicTools"], serde_json::Value::Null);
        assert_eq!(attempts[1]["historyMode"], "paginated");
        assert_eq!(attempts[2]["dynamicTools"], serde_json::Value::Null);
        assert_eq!(attempts[2]["historyMode"], serde_json::Value::Null);
    }

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn embedded_server_dispatches_only_its_own_dynamic_tools() -> Result<()> {
    let (mut app, mut events, _ops) = make_test_app_with_channels().await;
    let codex_home = tempdir()?;
    app.config.codex_home = codex_home.path().to_path_buf().abs();
    app.config.sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
    let app_server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    for (id, namespace, expected_success) in [(100, "codex_app", false), (101, "codex_tui", true)] {
        app.handle_app_server_event(
            &app_server,
            codex_app_server_client::AppServerEvent::ServerRequest(Box::new(
                ServerRequest::DynamicToolCall {
                    request_id: AppServerRequestId::Integer(id),
                    params: codex_app_server_protocol::DynamicToolCallParams {
                        supported_result_format: None,
                        thread_id: "thread-1".to_string(),
                        turn_id: "turn-1".to_string(),
                        call_id: "call-1".to_string(),
                        namespace: Some(namespace.to_string()),
                        tool: "list_threads".to_string(),
                        arguments: serde_json::json!({}),
                    },
                },
            )),
        )
        .await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        app.app_event_tx = AppEventSender::new(tx);
        drop(events);
        events = rx;
        let completion = app.saved_openings.next_event(&mut events);
        let AppEvent::DynamicToolCallCompleted { response, .. } =
            tokio::time::timeout(Duration::from_secs(5), completion)
                .await?
                .expect("embedded dynamic calls must receive a response")
        else {
            panic!("expected a dynamic tool response")
        };
        assert_eq!(response.success, expected_success);
    }
    app_server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn dynamic_tool_requests_ignore_other_namespaces_and_dispatch_tui_namespace() -> Result<()> {
    use HistoryCapabilities::ConfigReadUnsupported;
    use HistoryCapabilities::Current;
    use codex_app_server_protocol::AuthMode::ApiKey;
    use codex_app_server_protocol::AuthMode::Chatgpt;

    let on = Some(true);
    let blue = Some("daybreakBlue");
    for (
        rollout_enabled,
        auth_mode,
        api_key_cyber_access_programs,
        configured_daybreak,
        history_capabilities,
        expected_program,
    ) in [
        (true, Chatgpt, false, on, Current, blue),
        (true, Chatgpt, false, None, Current, blue),
        (false, Chatgpt, false, on, Current, None),
        (true, ApiKey, false, on, Current, None),
        (true, ApiKey, true, on, Current, blue),
        (true, ApiKey, false, None, Current, None),
        (true, ApiKey, true, None, Current, None),
        (
            true,
            Chatgpt,
            false,
            on,
            ConfigReadUnsupported(-32601),
            None,
        ),
        (
            true,
            Chatgpt,
            false,
            on,
            ConfigReadUnsupported(-32600),
            None,
        ),
        (
            true,
            Chatgpt,
            false,
            None,
            HistoryCapabilities::MissingDaybreakMetadata,
            None,
        ),
    ] {
        boxed_future!(check_dynamic_tool_requests(
            rollout_enabled,
            auth_mode,
            api_key_cyber_access_programs,
            configured_daybreak,
            history_capabilities,
            expected_program,
        ))
        .await?;
    }
    Ok(())
}

async fn check_dynamic_tool_requests(
    rollout_enabled: bool,
    auth_mode: codex_app_server_protocol::AuthMode,
    api_key_cyber_access_programs: bool,
    configured_daybreak: Option<bool>,
    history_capabilities: HistoryCapabilities,
    expected_program: Option<&str>,
) -> Result<()> {
    let (mut app, mut events, _ops) = make_test_app_with_channels().await;
    app.saved_openings.tx = app.app_event_tx.clone();
    app.config
        .features
        .set_enabled(Feature::CliDaybreak, rollout_enabled)?;
    let codex_home = tempdir()?;
    let backend = wiremock::MockServer::start().await;
    let backend_url = format!("{}/backend-api", backend.uri());
    let api_url = format!("{}/v1", backend.uri());
    app.config.model_provider.base_url = Some(api_url.clone());
    app.config.codex_home = codex_home.path().to_path_buf().abs();
    app.config.sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
    let mut catalog = codex_models_manager::bundled_models_response()?;
    for model in &mut catalog.models {
        model.available_access_programs =
            Some(codex_protocol::openai_models::ModelAccessPrograms {
                daybreak_availability: Default::default(),
                has_unknown_cyber_programs: false,
                cyber: vec![codex_protocol::turn_input::CyberAccessProgram::DaybreakBlue],
            });
    }
    let catalog_path = codex_home.path().join("models.json");
    std::fs::write(&catalog_path, serde_json::to_vec(&catalog)?)?;
    // The server's target-thread config may differ from the launching TUI's defaults.
    let daybreak = configured_daybreak
        .map(|enabled| format!("daybreak = {enabled}\n"))
        .unwrap_or_default();
    std::fs::write(
        codex_home.path().join("config.toml"),
        format!(
            "{daybreak}model_catalog_json = {:?}\nchatgpt_base_url = {backend_url:?}\ncli_auth_credentials_store = \"file\"\nopenai_base_url = {api_url:?}\nfeatures.cli_daybreak = {rollout_enabled}\nfeatures.api_key_cyber_access_programs = {api_key_cyber_access_programs}\n",
            catalog_path.display().to_string()
        ),
    )?;
    app.config.chatgpt_base_url = backend_url;
    app.config.model_catalog = Some(catalog);
    app.config.cli_auth_credentials_store_mode = codex_login::AuthCredentialsStoreMode::File;
    app_test_support::write_chatgpt_auth(
        codex_home.path(),
        app_test_support::ChatGptAuthFixture::new("test-token")
            .chatgpt_user_id("test-user")
            .plan_type("plus"),
        codex_login::AuthCredentialsStoreMode::File,
    )
    .expect("write fixture auth");
    if auth_mode == codex_app_server_protocol::AuthMode::ApiKey {
        codex_login::login_with_api_key(
            codex_home.path(),
            "test-key",
            codex_login::AuthCredentialsStoreMode::File,
            codex_login::AuthKeyringBackendKind::default(),
        )?;
    }
    app.config
        .permissions
        .set_permission_profile(PermissionProfile::workspace_write_with(
            &[app.config.cwd.clone()],
            codex_protocol::permissions::NetworkSandboxPolicy::Restricted,
            /*exclude_tmpdir_env_var*/ true,
            /*exclude_slash_tmp*/ true,
        ))?;
    let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
        &app.config,
        history_capabilities,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ Some("Unavailable name"),
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::without_managed_config_for_tests(),
    )
    .await?;
    let thread_id = app_server
        .start_thread(&app.config)
        .await?
        .session
        .thread_id
        .to_string();

    for namespace in [Some("codex_app"), None] {
        app.handle_app_server_event(
            &app_server,
            codex_app_server_client::AppServerEvent::ServerRequest(Box::new(
                ServerRequest::DynamicToolCall {
                    request_id: AppServerRequestId::Integer(100),
                    params: codex_app_server_protocol::DynamicToolCallParams {
                        supported_result_format: None,
                        thread_id: thread_id.clone(),
                        turn_id: "turn-1".to_string(),
                        call_id: "call-1".to_string(),
                        namespace: namespace.map(str::to_string),
                        tool: "list_threads".to_string(),
                        arguments: serde_json::json!({}),
                    },
                },
            )),
        )
        .await;
        assert!(events.try_recv().is_err());
    }

    app.handle_app_server_event(
        &app_server,
        codex_app_server_client::AppServerEvent::ServerRequest(Box::new(
            ServerRequest::DynamicToolCall {
                request_id: AppServerRequestId::Integer(101),
                params: codex_app_server_protocol::DynamicToolCallParams {
                    supported_result_format: None,
                    thread_id: thread_id.clone(),
                    turn_id: "turn-1".to_string(),
                    call_id: "call-2".to_string(),
                    namespace: Some("codex_tui".to_string()),
                    tool: "list_threads".to_string(),
                    arguments: serde_json::json!({}),
                },
            },
        )),
    )
    .await;

    let event = tokio::time::timeout(std::time::Duration::from_secs(/*secs*/ 5), events.recv())
        .await?
        .expect("dynamic tool completion event");
    let AppEvent::DynamicToolCallCompleted {
        backend_id,
        generation,
        request_id,
        response,
    } = event
    else {
        panic!("expected a dynamic tool completion event")
    };
    assert_eq!(request_id, AppServerRequestId::Integer(101));
    assert!(response.success, "{response:?}");
    let list_requests = recorded_params(&requests, "thread/list");
    assert_eq!(list_requests.len(), 1);
    assert_eq!(list_requests[0]["useStateDbOnly"], true);
    assert_eq!(list_requests[0]["sourceKinds"], serde_json::Value::Null);

    let mut tui = crate::tui::test_support::make_test_tui()?;
    // Box each dispatcher await so this test does not retain its large future inline.
    Box::pin(app.handle_event(
        &mut tui,
        &mut app_server,
        AppEvent::DynamicToolCallCompleted {
            backend_id,
            generation,
            request_id,
            response,
        },
    ))
    .await?;
    let completed = tokio::time::timeout(std::time::Duration::from_secs(/*secs*/ 5), async {
        loop {
            if let Some(response) = recorded_params(&requests, "server/request/response").pop() {
                break response;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(completed["success"], true);

    app.handle_app_server_event(
        &app_server,
        codex_app_server_client::AppServerEvent::ServerRequest(Box::new(
            ServerRequest::DynamicToolCall {
                request_id: AppServerRequestId::Integer(102),
                params: codex_app_server_protocol::DynamicToolCallParams {
                    supported_result_format: None,
                    thread_id: thread_id.clone(),
                    turn_id: "turn-1".to_string(),
                    call_id: "call-3".to_string(),
                    namespace: Some("codex_tui".to_string()),
                    tool: "set_thread_title".to_string(),
                    arguments: serde_json::json!({"threadId": thread_id, "title": "Renamed"}),
                },
            },
        )),
    )
    .await;
    let AppEvent::DynamicToolCallCompleted { response, .. } =
        tokio::time::timeout(std::time::Duration::from_secs(/*secs*/ 5), events.recv())
            .await?
            .expect("dynamic mutation completion event")
    else {
        panic!("expected a dynamic mutation completion event")
    };
    assert!(response.success, "{response:?}");
    assert_eq!(
        recorded_params(&requests, "thread/name/set")[0]["name"],
        "Renamed"
    );

    for (index, tool) in crate::dynamic_tools::DELEGATION_TOOLS
        .into_iter()
        .enumerate()
    {
        app.handle_app_server_event(
            &app_server,
            codex_app_server_client::AppServerEvent::ServerRequest(Box::new(
                ServerRequest::DynamicToolCall {
                    request_id: AppServerRequestId::String(format!("rejected-{index}")),
                    params: codex_app_server_protocol::DynamicToolCallParams {
                        supported_result_format: None,
                        thread_id: thread_id.clone(),
                        turn_id: "turn-1".to_string(),
                        call_id: format!("rejected-{index}"),
                        namespace: Some("codex_tui".to_string()),
                        tool: tool.to_string(),
                        arguments: serde_json::json!({}),
                    },
                },
            )),
        )
        .await;
        let AppEvent::DynamicToolCallCompleted { response, .. } = events
            .try_recv()
            .expect("legacy delegation call must receive an immediate rejection")
        else {
            panic!("expected a legacy delegation failure response")
        };
        assert!(!response.success);
    }

    let creation_source = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Legacy,
        "Background task source",
    )?;
    app_server
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            creation_source,
            crate::app_server_session::ResumeModelSettings::RestoreFromThread,
        )
        .await?;
    let project: codex_app_server_protocol::ProjectCreateResponse = app_server
        .request_handle()
        .request_typed(ClientRequest::ProjectCreate {
            request_id: AppServerRequestId::String("create-source-project".to_string()),
            params: codex_app_server_protocol::ProjectCreateParams {
                name: "Source project".to_string(),
                roots: vec![codex_app_server_protocol::ProjectRoot {
                    path: app.config.cwd.clone(),
                }],
                metadata: None,
                idempotency_key: "source-project".to_string(),
            },
        })
        .await?;
    let _: codex_app_server_protocol::ThreadMetadataUpdateResponse = app_server
        .request_handle()
        .request_typed(ClientRequest::ThreadMetadataUpdate {
            request_id: AppServerRequestId::String("assign-source-project".to_string()),
            params: codex_app_server_protocol::ThreadMetadataUpdateParams {
                thread_id: creation_source.to_string(),
                project_id: Some(project.project.id.clone()),
                daybreak_enabled: Some(false),
                git_info: None,
            },
        })
        .await?;
    let source_settings: codex_app_server_protocol::ThreadResumeResponse = app_server
        .request_handle()
        .request_typed(ClientRequest::ThreadResume {
            request_id: AppServerRequestId::String("read-source-sandbox".to_string()),
            params: codex_app_server_protocol::ThreadResumeParams {
                thread_id: creation_source.to_string(),
                ..codex_app_server_protocol::ThreadResumeParams::default()
            },
        })
        .await?;
    let source_sandbox = if source_settings.active_permission_profile.is_some() {
        serde_json::Value::Null
    } else {
        serde_json::to_value(source_settings.sandbox)?
    };
    dynamic_tool_test_support::spawn_approved_task_tool_call(
        &app,
        &app_server,
        AppServerRequestId::Integer(103),
        codex_app_server_protocol::DynamicToolCallParams {
            supported_result_format: None,
            thread_id: creation_source.to_string(),
            turn_id: "turn-1".to_string(),
            call_id: "call-4".to_string(),
            namespace: Some("codex_tui".to_string()),
            tool: "create_thread".to_string(),
            arguments: serde_json::json!({
                "prompt": "Check <main> & report",
                "title": "Unavailable name"
            }),
        },
    );
    let registration =
        tokio::time::timeout(std::time::Duration::from_secs(/*secs*/ 5), events.recv())
            .await?
            .expect("background task registration event");
    let AppEvent::DynamicToolThreadStarted {
        backend_id,
        thread,
        task_tools_available,
        registered,
    } = registration
    else {
        panic!("expected background task registration before its first turn: {registration:?}")
    };
    assert!(recorded_params(&requests, "turn/start").is_empty());
    let created_thread_id = ThreadId::from_string(&thread.id)?;
    let expected_thread = thread.clone();
    app.backend_registry.disconnect(app_server.backend_id());
    let (stale_ack, receipt) = tokio::sync::oneshot::channel();
    let stale = AppEvent::DynamicToolThreadStarted {
        backend_id,
        thread: thread.clone(),
        task_tools_available,
        registered: stale_ack,
    };
    Box::pin(app.handle_event(&mut tui, &mut app_server, stale)).await?;
    assert!(receipt.await.is_err());
    assert_eq!(app.backend_registry.owner(created_thread_id), None);
    app.backend_registry.connect(&app_server);
    Box::pin(app.handle_event(
        &mut tui,
        &mut app_server,
        AppEvent::DynamicToolThreadStarted {
            backend_id,
            thread,
            task_tools_available,
            registered,
        },
    ))
    .await?;
    assert_eq!(
        app.threads.overview.threads[&created_thread_id],
        Some(expected_thread)
    );
    assert!(
        app.threads
            .overview
            .dispatched_requests
            .contains_key(&created_thread_id)
    );
    assert!(app_server.task_tools_available(created_thread_id));
    let AppEvent::DynamicToolCallCompleted { response, .. } =
        tokio::time::timeout(std::time::Duration::from_secs(/*secs*/ 5), events.recv())
            .await?
            .expect("background task creation completion")
    else {
        panic!("expected a background task completion event")
    };
    assert!(response.success, "{response:?}");
    assert_eq!(
        recorded_params(&requests, "thread/start")
            .last()
            .expect("background task creation")["projectId"],
        project.project.id
    );
    assert_eq!(
        recorded_params(&requests, "thread/start").last().unwrap()["daybreakEnabled"],
        serde_json::json!(
            configured_daybreak.filter(|_| rollout_enabled && history_capabilities == HistoryCapabilities::Current)
        )
    );
    assert_eq!(
        recorded_params(&requests, "thread/start")
            .last()
            .expect("background task creation")["permissions"],
        serde_json::json!(
            source_settings
                .active_permission_profile
                .map(|profile| profile.id)
        )
    );
    let turn = recorded_params(&requests, "turn/start")
        .pop()
        .expect("background task turn request");
    assert_eq!(
        turn["cyberAccessProgram"],
        serde_json::json!(expected_program)
    );
    assert_eq!(turn["input"], serde_json::json!([]));
    assert_eq!(
        turn["toolOutput"],
        serde_json::json!({
            "name": "create_thread",
            "namespace": "codex_tui",
            "kind": "delegation",
            "retain": true,
            "output": format!(
                "<codex_delegation>\n  <source_thread_id>{creation_source}</source_thread_id>\n  <input>Check &lt;main&gt; &amp; report</input>\n</codex_delegation>"
            )
        })
    );
    assert_eq!(turn["sandboxPolicy"], source_sandbox);
    app.handle_app_server_event(
        &app_server,
        codex_app_server_client::AppServerEvent::ServerRequest(Box::new(exec_approval_request(
            created_thread_id,
            "turn-2",
            "item-1",
            /*approval_id*/ None,
        ))),
    )
    .await;
    assert_eq!(
        app.threads.overview.dispatched_requests[&created_thread_id].len(),
        1
    );

    let config_path = codex_home.path().join("config.toml");
    let config = std::fs::read_to_string(&config_path)?;
    if configured_daybreak.is_some() {
        std::fs::write(
            &config_path,
            config.replacen("daybreak = true", "daybreak = false", 1),
        )?;
    } else if auth_mode == codex_app_server_protocol::AuthMode::ApiKey {
        // Refreshed settings can advertise forwarding on a running session that started without it.
        std::fs::write(
            &config_path,
            config.replace(
                "features.api_key_cyber_access_programs = false",
                "features.api_key_cyber_access_programs = true",
            ),
        )?;
    }

    dynamic_tool_test_support::spawn_approved_task_tool_call(
        &app,
        &app_server,
        AppServerRequestId::Integer(104),
        codex_app_server_protocol::DynamicToolCallParams {
            supported_result_format: None,
            thread_id: thread_id.clone(),
            turn_id: "turn-1".to_string(),
            call_id: "call-5".to_string(),
            namespace: Some("codex_tui".to_string()),
            tool: "send_message_to_thread".to_string(),
            arguments: serde_json::json!({
                "threadId": created_thread_id,
                "prompt": "Follow <up> & report"
            }),
        },
    );
    let AppEvent::DynamicToolThreadStarted {
        backend_id,
        thread,
        task_tools_available,
        registered,
    } = tokio::time::timeout(std::time::Duration::from_secs(/*secs*/ 5), events.recv())
        .await?
        .expect("follow-up task registration event")
    else {
        panic!("expected follow-up task registration before its next turn")
    };
    assert_eq!(ThreadId::from_string(&thread.id)?, created_thread_id);
    assert_eq!(recorded_params(&requests, "turn/start").len(), 1);
    Box::pin(app.handle_event(
        &mut tui,
        &mut app_server,
        AppEvent::DynamicToolThreadStarted {
            backend_id,
            thread,
            task_tools_available,
            registered,
        },
    ))
    .await?;
    let AppEvent::DynamicToolCallCompleted { response, .. } =
        tokio::time::timeout(std::time::Duration::from_secs(/*secs*/ 5), events.recv())
            .await?
            .expect("follow-up task completion")
    else {
        panic!("expected a follow-up task completion event")
    };
    assert!(response.success, "{response:?}");
    let turn = &recorded_params(&requests, "turn/start")[1];
    assert_eq!(
        turn["cyberAccessProgram"],
        serde_json::json!(expected_program)
    );
    assert_eq!(turn["input"], serde_json::json!([]));
    assert_eq!(
        turn["toolOutput"],
        serde_json::json!({
            "name": "send_message_to_thread",
            "namespace": "codex_tui",
            "kind": "delegation",
            "retain": true,
            "output": format!(
                "<codex_delegation>\n  <source_thread_id>{thread_id}</source_thread_id>\n  <input>Follow &lt;up&gt; &amp; report</input>\n</codex_delegation>"
            )
        })
    );

    app.threads.dynamic_tool_tasks.insert(
        (app_server.backend_id(), AppServerRequestId::Integer(105)),
        dynamic_tool_tasks::DynamicToolTask {
            source: thread_id,
            deferred: None,
            generation: uuid::Uuid::new_v4(),
            reply: app_server
                .request_handle()
                .server_request_reply_handle(AppServerRequestId::Integer(105)),
            task: Some(AbortOnDropHandle::new(tokio::spawn(std::future::pending()))),
        },
    );
    assert_matches!(
        app.handle_exit_mode(&mut app_server, ExitMode::ShutdownFirst)
            .await,
        AppRunControl::Exit(ExitReason::UserRequested)
    );
    let cancelled = tokio::time::timeout(Duration::from_secs(/*secs*/ 5), async {
        loop {
            if let Some(response) = recorded_params(&requests, "server/request/response")
                .into_iter()
                .find(|response| response["success"] == false)
            {
                break response;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(cancelled["success"], false);
    assert!(app.threads.dynamic_tool_tasks.is_empty());

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn older_pagination_reconciles_review_prompts_across_page_boundaries() -> Result<()> {
    let (mut app, codex_home) = make_history_test_app().await?;
    // The inline scrollback row cap fixes the page boundary around the review marker.
    app.local_settings.transcript_mode = crate::transcript_mode::TranscriptMode::Terminal;
    app.local_settings.tui.alternate_screen = codex_config::types::AltScreenMode::Never;
    app.local_settings.tui.terminal_resize_reflow_max_rows = Some(100);
    let thread_id = create_fake_paginated_rollout(
        codex_home.path(),
        "2026-01-02T00-00-00",
        "2026-01-02T00:00:00Z",
        "older visible prompt",
        Some(app.config.model_provider_id.as_str()),
        /*git_info*/ None,
    )
    .map_err(|error| color_eyre::eyre::eyre!("failed to create paginated rollout: {error}"))?;
    let thread_id = ThreadId::from_string(&thread_id)?;
    let path = rollout_path(
        codex_home.path(),
        "2026-01-02T00-00-00",
        &thread_id.to_string(),
    );
    let mut records = std::fs::read_to_string(&path)?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let user_item = |id: &str, text: &str| {
        TurnItem::UserMessage(UserMessageItem {
            id: id.to_string(),
            client_id: None,
            content: vec![CoreUserInput::Text {
                text: text.to_string(),
                text_elements: Vec::new(),
            }],
        })
    };
    let mut items = vec![
        user_item("older-visible-prompt", "older visible prompt"),
        TurnItem::EnteredReviewMode(EnteredReviewModeItem {
            id: "cross-page-review-start".to_string(),
            target: ReviewTarget::UncommittedChanges,
            user_facing_hint: "review started".to_string(),
        }),
        user_item("hidden-review-prompt", "hidden cross-page review prompt"),
    ];
    items.extend((0..97).map(|index| {
        TurnItem::AgentMessage(AgentMessageItem {
            file_environment: None,
            moderation: None,
            id: format!("review-output-{index}"),
            content: vec![AgentMessageContent::Text {
                text: format!("review output {index}"),
            }],
            phase: None,
            memory_citation: None,
            delivery: None,
            questions: None,
            content_format: None,
            rendering: None,
        })
    }));
    items.extend([
        TurnItem::ExitedReviewMode(ExitedReviewModeItem {
            id: "cross-page-review-end".to_string(),
            review_output: None,
        }),
        user_item("newer-visible-prompt", "newer visible prompt"),
    ]);
    let events = std::iter::once(EventMsg::TurnStarted(TurnStartedEvent {
        turn_attribution: None,
        turn_id: "cross-page-review-turn".to_string(),
        client_turn_id: None,
        root_turn_id: None,
        trace_id: None,
        started_at: None,
        model_context_window: None,
        collaboration_mode_kind: Default::default(),
    }))
    .chain(items.into_iter().map(|item| {
        EventMsg::ItemCompleted(ItemCompletedEvent {
            content_token_count: None,
            thread_id,
            turn_id: "cross-page-review-turn".to_string(),
            item,
            started_at_ms: None,
            completed_at_ms: 0,
        })
    }));
    for event in events {
        records.push(serde_json::json!({
            "timestamp": "2026-01-02T00:00:00Z",
            "ordinal": records.len(),
            "type": "event_msg",
            "payload": serde_json::to_value(event)?,
        }));
    }
    let records = records
        .into_iter()
        .map(|record| record.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(path, format!("{records}\n"))?;
    let (mut app_server, _requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    let started = app_server
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            thread_id,
            crate::app_server_session::ResumeModelSettings::RestoreFromThread,
        )
        .await?;
    let initial_cells = crate::thread_transcript::thread_items_to_transcript_cells(
        Some(thread_id),
        &app.config.cwd,
        started.turns.iter().flat_map(Turn::item_payloads).cloned(),
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        Some(&app.config),
    );
    app.bind_test_backend(app_server.backend_id());
    app.enqueue_primary_thread_session(started.session, started.turns)
        .await?;
    app.thread_ledger.current_mut().transcript_cells = initial_cells;
    assert_eq!(
        app.thread_ledger.current_mut().transcript_cells
            .iter()
            .filter_map(|cell| cell.as_any().downcast_ref::<UserHistoryCell>())
            .map(|user| user.message.as_str())
            .collect::<Vec<_>>(),
        vec!["hidden cross-page review prompt", "newer visible prompt"]
    );
    app.thread_ledger.current_mut().backtrack.overlay_preview_active = true;
    app.thread_ledger.current_mut().backtrack.nth_user_message = 1;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    app.open_transcript_overlay(&mut tui);
    app.apply_backtrack_selection_internal(app.thread_ledger.current().backtrack.nth_user_message);
    let cursor = app_server
        .begin_older_history_page(thread_id)
        .expect("review-mode marker should remain on an older page");
    let request_id = app_server.next_request_id();
    let page: ThreadItemsListResponse = app_server
        .request_handle()
        .request_typed(ClientRequest::ThreadItemsList {
            request_id,
            params: ThreadItemsListParams {
                thread_id: thread_id.to_string(),
                defer_images: false,
                turn_id: None,
                cursor: Some(ThreadItemsListCursor::Opaque(cursor.clone())),
                limit: Some(crate::app_server_session::HISTORY_ITEM_PAGE_LIMIT),
                sort_direction: Some(SortDirection::Desc),
                defer_output: None,
            },
        })
        .await?;
    app.handle_older_history_page(&mut tui, &mut app_server, thread_id, &cursor, Ok(page))
        .await?;

    let visible_user_messages = app
        .thread_ledger.current_mut().transcript_cells
        .iter()
        .filter_map(|cell| cell.as_any().downcast_ref::<UserHistoryCell>())
        .map(|user| user.message.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        visible_user_messages,
        vec!["older visible prompt", "newer visible prompt"]
    );
    assert_eq!(app.thread_ledger.current().backtrack.nth_user_message, 1);
    let area = ratatui::layout::Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 80, /*height*/ 12,
    );
    let mut buffer = Buffer::empty(area);
    let Some(Overlay::Transcript(overlay)) = app.overlay.as_mut() else {
        panic!("expected a transcript overlay");
    };
    overlay.render(area, &mut buffer);
    let highlighted_output = area
        .positions()
        .filter(|position| {
            buffer[*position]
                .style()
                .add_modifier
                .contains(ratatui::style::Modifier::REVERSED)
        })
        .map(|position| buffer[position].symbol())
        .collect::<String>();
    let highlighted_message = visible_user_messages
        .iter()
        .find(|message| highlighted_output.contains(message.as_str()))
        .expect("the selected user message should remain highlighted");
    insta::assert_snapshot!(
        format!(
            "{}\nhighlighted: {highlighted_message}",
            visible_user_messages.join("\n")
        ),
        @r"
    older visible prompt
    newer visible prompt
    highlighted: newer visible prompt
    ");

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn transcript_alt_beginning_loads_every_older_history_page() -> Result<()> {
    let (mut app, mut app_event_rx, _op_rx) = make_test_app_with_channels().await;
    let codex_home = tempdir()?;
    app.config.codex_home = codex_home.path().to_path_buf().abs();
    app.config.sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
    app.local_settings.tui.terminal_resize_reflow_max_rows = Some(2);
    let thread_id = create_fake_paginated_rollout(
        codex_home.path(),
        "2026-01-02T00-00-00",
        "2026-01-02T00:00:00Z",
        "multi-page transcript",
        Some(app.config.model_provider_id.as_str()),
        /*git_info*/ None,
    )
    .map_err(|error| color_eyre::eyre::eyre!("failed to create paginated rollout: {error}"))?;
    let thread_id = ThreadId::from_string(&thread_id)?;
    let path = rollout_path(
        codex_home.path(),
        "2026-01-02T00-00-00",
        &thread_id.to_string(),
    );
    let mut records = std::fs::read_to_string(&path)?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let events = std::iter::once(EventMsg::TurnStarted(TurnStartedEvent {
        turn_attribution: None,
        turn_id: "multi-page-turn".to_string(),
        client_turn_id: None,
        root_turn_id: None,
        trace_id: None,
        started_at: None,
        model_context_window: None,
        collaboration_mode_kind: Default::default(),
    }))
    .chain((0..305).map(|index| {
        EventMsg::ItemCompleted(ItemCompletedEvent {
            content_token_count: None,
            thread_id,
            turn_id: "multi-page-turn".to_string(),
            item: TurnItem::AgentMessage(AgentMessageItem {
                file_environment: None,
                moderation: None,
                id: format!("history-item-{index}"),
                content: vec![AgentMessageContent::Text {
                    text: format!("history output {index}"),
                }],
                phase: None,
                memory_citation: None,
                delivery: None,
                questions: None,
                content_format: None,
                rendering: None,
            }),
            started_at_ms: None,
            completed_at_ms: 0,
        })
    }));
    for event in events {
        records.push(serde_json::json!({
            "timestamp": "2026-01-02T00:00:00Z",
            "ordinal": records.len(),
            "type": "event_msg",
            "payload": serde_json::to_value(event)?,
        }));
    }
    let records = records
        .into_iter()
        .map(|record| record.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(path, format!("{records}\n"))?;

    let (mut app_server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    let started = app_server
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            thread_id,
            crate::app_server_session::ResumeModelSettings::RestoreFromThread,
        )
        .await?;
    let initial_cells = crate::thread_transcript::thread_items_to_transcript_cells(
        Some(thread_id),
        &app.config.cwd,
        started.turns.iter().flat_map(Turn::item_payloads).cloned(),
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        Some(&app.config),
    );
    app.bind_test_backend(app_server.backend_id());
    app.enqueue_primary_thread_session(started.session, started.turns)
        .await?;
    app.thread_ledger.current_mut().transcript_cells = initial_cells;
    while app_event_rx.try_recv().is_ok() {}
    let initial_turn_requests = recorded_params(&requests, "thread/turns/list").len();
    let initial_item_requests = recorded_params(&requests, "thread/items/list").len();
    let export_path = codex_home.path().join("complete-export.md");
    app.thread_ledger.current_mut().chat_widget
        .set_queue_autosend_suppressed(/*suppressed*/ true);
    app.thread_ledger.current_mut().chat_widget.insert_str("queued after export");
    app.thread_ledger.current_mut().chat_widget
        .handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let mut tui = crate::tui::test_support::make_test_tui()?;
    // Keep the large dispatcher future off the Windows test thread's stack.
    Box::pin(app.handle_event(
        &mut tui,
        &mut app_server,
        AppEvent::ExportTranscript {
            destination: TranscriptExportDestination::File(export_path.clone()),
            loaded_only: false,
        },
    ))
    .await?;
    assert!(app.thread_ledger.current_mut().chat_widget.queued_user_message_texts().is_empty());
    let markdown = std::fs::read_to_string(export_path)?;
    assert!(
        (0..305)
            .map(|index| format!("history output {index}"))
            .eq(markdown.lines().filter(|line| line.starts_with("history")))
    );
    assert!(
        recorded_params(&requests, "thread/turns/list")[initial_turn_requests..]
            .iter()
            .all(|params| params["itemsView"] == "notLoaded")
    );
    assert!(
        recorded_params(&requests, "thread/items/list")[initial_item_requests..]
            .iter()
            .all(|params| {
                params["limit"] == crate::app_server_session::HISTORY_ITEM_PAGE_LIMIT
            })
    );
    app.thread_ledger.current_mut().scrollback_has_older_history = app_server.has_older_history(thread_id);
    assert!(app.thread_ledger.current_mut().scrollback_has_older_history);
    while app_event_rx.try_recv().is_ok() {}
    let initial_page_requests = recorded_params(&requests, "thread/items/list").len();
    app.open_transcript_overlay(&mut tui);

    app.handle_backtrack_overlay_event(
        &mut tui,
        &mut app_server,
        TuiEvent::Key(KeyEvent::new(KeyCode::Char('<'), KeyModifiers::ALT)),
    )?;
    while app_server.has_older_history(thread_id) {
        let event = tokio::time::timeout(Duration::from_secs(5), app_event_rx.recv())
            .await?
            .ok_or_else(|| color_eyre::eyre::eyre!("history event channel closed"))?;
        if matches!(event, AppEvent::OlderThreadHistoryLoaded { .. }) {
            Box::pin(app.handle_event(&mut tui, &mut app_server, event)).await?;
        }
    }

    assert!(recorded_params(&requests, "thread/items/list").len() >= initial_page_requests + 3);
    assert!(app.thread_ledger.current_mut().transcript_cells.iter().any(|cell| {
        cell.display_lines(/*width*/ 80)
            .iter()
            .any(|line| line.to_string().contains("history output 0"))
    }));
    let Some(Overlay::Transcript(overlay)) = app.overlay.as_mut() else {
        panic!("expected transcript overlay after beginning navigation");
    };
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 80, /*height*/ 12,
    );
    let mut buffer = Buffer::empty(area);
    overlay.render(area, &mut buffer);
    let visible = (area.y..area.bottom())
        .map(|y| {
            (area.x..area.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(visible.contains("history output 0"), "{visible}");
    assert!(!visible.contains("history output 304"), "{visible}");
    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn remote_legacy_history_start_negotiates_once_for_resume_and_fork() -> Result<()> {
    let (app, _codex_home) = make_history_test_app().await?;
    let legacy_thread_id =
        create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "legacy history")?;
    let paginated_thread_id = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Paginated,
        "paginated history",
    )?;
    let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
        &app.config,
        HistoryCapabilities::LegacyOnly,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::default(),
    )
    .await?;

    let started = app_server.start_thread(&app.config).await?;
    let resumed = app_server
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            legacy_thread_id,
            crate::app_server_session::ResumeModelSettings::RestoreFromThread,
        )
        .await?;
    let forked = app_server
        .fork_thread(&app.local_settings, app.config.clone(), legacy_thread_id)
        .await?;

    assert_ne!(started.session.thread_id, legacy_thread_id);
    assert_eq!(resumed.session.thread_id, legacy_thread_id);
    assert_ne!(forked.session.thread_id, legacy_thread_id);
    let starts = recorded_params(&requests, "thread/start");
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0]["historyMode"], "paginated");
    assert_eq!(starts[1]["historyMode"], serde_json::Value::Null);

    for method in ["thread/resume", "thread/fork"] {
        let params = recorded_params(&requests, method);
        assert_eq!(params.len(), 1, "legacy {method} must not be reprobed");
        assert_ne!(params[0]["excludeTurns"], true);
    }
    assert!(recorded_params(&requests, "thread/turns/list").is_empty());
    assert!(recorded_params(&requests, "thread/items/list").is_empty());

    let initial_read_count = recorded_params(&requests, "thread/read").len();
    let exported = crate::app::transcript_export::load_export_transcript(
        &mut app_server,
        paginated_thread_id,
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        Some(&app.config),
        vec![Arc::new(PlainHistoryCell::new(vec!["visible".into()]))],
    )
    .await
    .map_err(|error| color_eyre::eyre::eyre!(error))?;
    assert_eq!(exported[0].raw_lines()[0].to_string(), "visible");
    assert!(
        recorded_params(&requests, "thread/read")[initial_read_count..]
            .iter()
            .any(|params| params["includeTurns"] == true)
    );
    assert_eq!(recorded_params(&requests, "thread/turns/list").len(), 1);

    let (_status_sender, status_updates) = tokio::sync::broadcast::channel(/*capacity*/ 1);
    let response = crate::dynamic_tools::execute(
        app_server.request_handle(),
        codex_app_server_protocol::DynamicToolCallParams {
            supported_result_format: None,
            thread_id: started.session.thread_id.to_string(),
            turn_id: "source-turn".to_string(),
            call_id: "legacy-wait".to_string(),
            namespace: Some(crate::dynamic_tools::NAMESPACE.to_string()),
            tool: "wait_threads".to_string(),
            arguments: serde_json::json!({
                "targets": [{"threadId": legacy_thread_id}],
                "timeoutMs": 0
            }),
        },
        codex_app_server_protocol::ThreadStartParams::default(),
        app.config.features.get().clone(),
        status_updates,
        /*origin*/ None,
    )
    .await;
    assert!(response.success, "{response:?}");
    assert!(
        recorded_params(&requests, "thread/read")
            .iter()
            .any(|params| {
                params["threadId"] == legacy_thread_id.to_string() && params["includeTurns"] == true
            })
    );

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn remote_legacy_history_start_retries_unsupported_paginated_variant() -> Result<()> {
    let (app, _codex_home) = make_history_test_app().await?;
    let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
        &app.config,
        HistoryCapabilities::LegacyOnlyUnsupportedVariant,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::default(),
    )
    .await?;

    app_server.start_thread(&app.config).await?;

    let starts = recorded_params(&requests, "thread/start");
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0]["historyMode"], "paginated");
    assert_eq!(starts[1]["historyMode"], serde_json::Value::Null);

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LegacyHistoryRequest {
    Resume,
    Fork,
}

async fn assert_remote_legacy_history_retry(request: LegacyHistoryRequest) -> Result<()> {
    let (app, _codex_home) = make_history_test_app().await?;
    let legacy_thread_id =
        create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "legacy history")?;
    let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
        &app.config,
        HistoryCapabilities::LegacyOnly,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::default(),
    )
    .await?;

    let method = match request {
        LegacyHistoryRequest::Resume => {
            let resumed = app_server
                .resume_thread(
                    &app.local_settings,
                    app.config.clone(),
                    legacy_thread_id,
                    crate::app_server_session::ResumeModelSettings::RestoreFromThread,
                )
                .await?;
            assert_eq!(resumed.session.thread_id, legacy_thread_id);
            "thread/resume"
        }
        LegacyHistoryRequest::Fork => {
            let forked = app_server
                .fork_thread(&app.local_settings, app.config.clone(), legacy_thread_id)
                .await?;
            assert_ne!(forked.session.thread_id, legacy_thread_id);
            "thread/fork"
        }
    };
    let attempts = recorded_params(&requests, method);
    if request == LegacyHistoryRequest::Resume {
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0]["excludeTurns"], true);
    } else {
        assert_eq!(attempts.len(), 1);
    }
    assert_ne!(
        attempts.last().expect("history request")["excludeTurns"],
        true
    );
    assert!(recorded_params(&requests, "thread/turns/list").is_empty());
    assert!(recorded_params(&requests, "thread/items/list").is_empty());

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn remote_legacy_history_resume_retries_generic_method_not_found() -> Result<()> {
    Box::pin(assert_remote_legacy_history_retry(
        LegacyHistoryRequest::Resume,
    ))
    .await
}

#[tokio::test]
async fn remote_legacy_history_fork_avoids_unsupported_fields() -> Result<()> {
    assert_remote_legacy_history_retry(LegacyHistoryRequest::Fork).await
}

#[tokio::test]
async fn paginated_fork_survives_post_response_hydration_failure() -> Result<()> {
    let (app, _codex_home) = Box::pin(make_history_test_app()).await?;
    let parent_thread_id = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Paginated,
        "paginated fork parent",
    )?;
    let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
        &app.config,
        HistoryCapabilities::ForkHydrationFails,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::default(),
    )
    .await?;

    let started = Box::pin(app_server.resume_thread(
        &app.local_settings,
        app.config.clone(),
        parent_thread_id,
        crate::app_server_session::ResumeModelSettings::RestoreFromThread,
    ))
    .await?;
    assert_eq!(started.session.thread_id, parent_thread_id);

    let forked =
        Box::pin(app_server.fork_thread(&app.local_settings, app.config.clone(), parent_thread_id))
            .await?;

    assert_ne!(forked.session.thread_id, parent_thread_id);
    assert_eq!(recorded_params(&requests, "thread/fork").len(), 1);

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}


#[tokio::test]
async fn paginated_workflows_never_request_full_thread_history() -> Result<()> {
    let (app, _codex_home) = make_history_test_app().await?;
    let paginated_thread_id = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Paginated,
        "paginated visible history",
    )?;
    let legacy_thread_id = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Legacy,
        "legacy visible history",
    )?;
    let (mut app_server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;

    app_server.remember_thread_history_mode(paginated_thread_id, ThreadHistoryMode::Legacy);
    let resumed = Box::pin(app_server.resume_thread(
        &app.local_settings,
        app.config.clone(),
        paginated_thread_id,
        crate::app_server_session::ResumeModelSettings::RestoreFromThread,
    ))
    .await?;
    assert_eq!(resumed.session.thread_id, paginated_thread_id);
    assert_eq!(recorded_params(&requests, "thread/read").len(), 1);
    let resume_requests = recorded_params(&requests, "thread/resume");
    assert_eq!(resume_requests.len(), 1);
    assert_eq!(resume_requests[0]["excludeTurns"], true);
    let cells = crate::thread_transcript::load_session_transcript(
        &mut app_server,
        paginated_thread_id,
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        Some(&app.config),
    )
    .await?;
    assert!(!cells.is_empty());
    Box::pin(app_server.fork_thread(&app.local_settings, app.config.clone(), paginated_thread_id))
        .await?;
    let mut side_config = app.config.clone();
    side_config.ephemeral = true;
    Box::pin(app_server.fork_side_thread(
        &crate::test_support::client_settings(&side_config),
        side_config,
        /*parent_permissions*/ None,
        paginated_thread_id,
        /*selected_profile*/ None,
        crate::app_server_session::SideChatStorage::Temporary,
    ))
    .await?;

    let paginated_reads = recorded_params(&requests, "thread/read");
    assert!(!paginated_reads.is_empty());
    assert!(
        paginated_reads
            .iter()
            .all(|params| params["includeTurns"] != true),
        "paginated workflows requested full history: {paginated_reads:?}"
    );
    assert!(!recorded_params(&requests, "thread/turns/list").is_empty());
    assert!(!recorded_params(&requests, "thread/items/list").is_empty());

    let previous_read_count = paginated_reads.len();
    let preview = crate::resume_picker::load_transcript_preview(
        &mut app_server,
        legacy_thread_id,
        Some(&app.config),
    )
    .await?;
    assert!(!preview.is_empty());
    let preview_reads = recorded_params(&requests, "thread/read");
    let preview_include_turns = preview_reads[previous_read_count..]
        .iter()
        .map(|params| params["includeTurns"].as_bool().unwrap_or(false))
        .collect::<Vec<_>>();
    assert_eq!(preview_include_turns, vec![false]);

    let previous_read_count = preview_reads.len();
    crate::thread_transcript::load_session_transcript(
        &mut app_server,
        legacy_thread_id,
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        Some(&app.config),
    )
    .await?;
    let legacy_reads = recorded_params(&requests, "thread/read");
    let legacy_include_turns = legacy_reads[previous_read_count..]
        .iter()
        .map(|params| params["includeTurns"].as_bool().unwrap_or(false))
        .collect::<Vec<_>>();
    assert_eq!(legacy_include_turns, vec![false, true]);

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn agents_overview_stop_uses_history_mode_for_turn_lookup() -> Result<()> {
    let (mut app, _codex_home) = make_history_test_app().await?;
    let paginated_thread_id = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Paginated,
        "paginated background task",
    )?;
    let cases = [
        (paginated_thread_id, vec![false], 1),
        (
            create_history_rollout(
                &app.config,
                ThreadHistoryMode::Legacy,
                "legacy background task",
            )?,
            vec![false, true],
            0,
        ),
    ];
    let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
        &app.config,
        HistoryCapabilities::Current,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::default(),
    )
    .await?;

    for (thread_id, expected_include_turns, expected_turn_page_count) in cases {
        let previous_reads = recorded_params(&requests, "thread/read");
        let previous_turn_page_count = recorded_params(&requests, "thread/turns/list").len();

        app.stop_agents_overview_thread(&mut app_server, thread_id)
            .await;

        let reads = recorded_params(&requests, "thread/read");
        let include_turns = reads[previous_reads.len()..]
            .iter()
            .map(|params| params["includeTurns"].as_bool().unwrap_or(false))
            .collect::<Vec<_>>();
        assert_eq!(include_turns, expected_include_turns);
        assert_eq!(
            recorded_params(&requests, "thread/turns/list").len() - previous_turn_page_count,
            expected_turn_page_count
        );
    }

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn agents_overview_seeds_loaded_threads_when_recent_listing_is_unavailable() -> Result<()> {
    for (capabilities, expected_sort_keys) in [
        (
            HistoryCapabilities::LegacyOnly,
            vec!["recency_at", "recency_at", "updated_at", "updated_at"],
        ),
        (
            HistoryCapabilities::FirstOverviewReadFails,
            vec!["recency_at", "recency_at"],
        ),
        (
            HistoryCapabilities::ThreadListFails,
            vec!["recency_at", "recency_at", "recency_at"],
        ),
    ] {
        let (mut app, _codex_home) = make_history_test_app().await?;
        let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
            &app.config,
            capabilities,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
            crate::app_server_session::ThreadParamsMode::Embedded,
            LoaderOverrides::default(),
        )
        .await?;
        if capabilities == HistoryCapabilities::ThreadListFails {
            // Saved turns alone do not establish a task during discovery.
            for mode in [ThreadHistoryMode::Legacy, ThreadHistoryMode::Paginated] {
                let hidden = create_history_rollout(&app.config, mode, /*preview*/ "")?;
                let model = app.resume_model_settings(&app.config);
                app_server
                    .resume_thread(&app.local_settings, app.config.clone(), hidden, model)
                    .await?;
            }
        }
        let fail_read = capabilities == HistoryCapabilities::FirstOverviewReadFails;
        let id = if fail_read {
            // A name makes this editor a task, even without a preview in recent history.
            let id = app_server
                .start_thread(&app.config)
                .await?
                .session
                .thread_id;
            app_server.thread_set_name(id, "Named task".into()).await?;
            id
        } else {
            let id = create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "Saved task")?;
            let model = app.resume_model_settings(&app.config);
            app_server
                .resume_thread(&app.local_settings, app.config.clone(), id, model)
                .await?;
            id
        };
        app.app_server_target = AppServerTarget::Embedded;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.app_event_tx = AppEventSender::new(tx);
        for attempt in 0..2 {
            if attempt == 0 && !fail_read {
                app.refresh_agents_overview_threads(&app_server);
            } else if attempt == 1 && fail_read {
                // A failed read must retry without a notification or reopening the overview.
                assert!(app.agents_overview.active_refresh.is_some());
            } else {
                app.open_agents_overview(&app_server);
            }
            let Some(AppEvent::AgentsOverviewThreadsLoaded { request_id, result }) =
                tokio::time::timeout(Duration::from_secs(10), rx.recv()).await?
            else {
                panic!("expected overview result")
            };
            app.apply_agents_overview_thread_refresh(&app_server, request_id, result);
            if fail_read && attempt == 0 {
                assert!(app.threads.overview.threads.is_empty());
                continue;
            }
            assert_eq!(
                app.threads
                    .overview
                    .threads
                    .keys()
                    .copied()
                    .collect::<Vec<_>>(),
                vec![id]
            );
            let initial_list_failed =
                attempt == 0 && capabilities == HistoryCapabilities::ThreadListFails;
            assert_eq!(
                app.agents_overview
                    .initialized
                    .contains(&app_server.backend_id()),
                !initial_list_failed
            );
            assert_eq!(
                app.agents_overview.has_more(&app.backend_registry),
                initial_list_failed
            );
            if attempt == 0 {
                app.handle_app_server_event(
                    &app_server,
                    AppServerEvent::ServerNotification(Box::new(
                        ServerNotification::ThreadStatusChanged(
                            codex_app_server_protocol::ThreadStatusChangedNotification {
                                thread_id: id.to_string(),
                                status: codex_app_server_protocol::ThreadStatus::Idle,
                            },
                        ),
                    )),
                )
                .await;
                assert!(app.agents_overview.active_refresh.is_none());
            }
        }
        if capabilities == HistoryCapabilities::ThreadListFails {
            let rows = &app.threads.overview.threads;
            let titles = app
                .agents_overview
                .visible_thread_ids
                .iter()
                .map(|id| rows[id].as_ref().unwrap().preview.as_str())
                .collect::<Vec<_>>();
            insta::assert_snapshot!(format!("{titles:?}"), @r#"["Saved task"]"#);
        }
        if fail_read {
            assert_eq!(recorded_params(&requests, "thread/loaded/list").len(), 1);
            assert_eq!(app.agents_overview.visible_thread_ids, [id]);
            assert_eq!(recorded_params(&requests, "thread/read").len(), 2);
        }
        let list_requests = recorded_params(&requests, "thread/list");
        let mut sort_keys = list_requests
            .iter()
            .map(|params| params["sortKey"].as_str().unwrap())
            .filter(|sort_key| *sort_key != "section_position")
            .collect::<Vec<_>>();
        sort_keys.sort_unstable();
        assert_eq!(sort_keys, expected_sort_keys);
        app_server.shutdown().await?;
        proxy.await??;
    }
    Ok(())
}

#[tokio::test]
async fn agents_overview_stop_uses_full_history_after_legacy_negotiation() -> Result<()> {
    let (mut app, _codex_home) = make_history_test_app().await?;
    let thread_id = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Paginated,
        "paginated background task",
    )?;
    let (mut app_server, requests, proxy) = start_recording_app_server_with_history(
        &app.config,
        HistoryCapabilities::LegacyOnly,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
        crate::app_server_session::ThreadParamsMode::Embedded,
        LoaderOverrides::default(),
    )
    .await?;
    app_server.start_thread(&app.config).await?;

    app.stop_agents_overview_thread(&mut app_server, thread_id)
        .await;

    let include_turns = recorded_params(&requests, "thread/read")
        .into_iter()
        .map(|params| params["includeTurns"].as_bool().unwrap_or(false))
        .collect::<Vec<_>>();
    assert_eq!(include_turns, vec![false, true]);
    assert!(recorded_params(&requests, "thread/turns/list").is_empty());

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn cold_paginated_subagent_transcript_excludes_inherited_parent_history() -> Result<()> {
    let (app, codex_home) = make_history_test_app().await?;
    let parent_thread_id = create_history_rollout(
        &app.config,
        ThreadHistoryMode::Paginated,
        "parent-only paginated history",
    )?;
    let child_timestamp = "2026-01-02T00-00-01";
    let child_thread_id = ThreadId::from_string(
        &create_fake_parented_rollout_with_source(
            codex_home.path(),
            child_timestamp,
            "2026-01-02T00:00:01Z",
            "child-only paginated history",
            Some(app.config.model_provider_id.as_str()),
            /*git_info*/ None,
            RolloutSessionSource::SubAgent(SubAgentSource::ThreadSpawn {
                parent_thread_id,
                depth: 1,
                agent_path: Some(
                    AgentPath::try_from("/root/worker").map_err(color_eyre::eyre::Report::msg)?,
                ),
                agent_nickname: Some("worker".to_string()),
                agent_role: Some("worker".to_string()),
            }),
            parent_thread_id.into(),
            parent_thread_id,
        )
        .map_err(|err| color_eyre::eyre::eyre!("failed to create subagent rollout: {err}"))?,
    )?;
    let child_rollout_path = rollout_path(
        codex_home.path(),
        child_timestamp,
        &child_thread_id.to_string(),
    );
    let mut child_lines = std::fs::read_to_string(&child_rollout_path)?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let mut meta = child_lines.remove(/*index*/ 0);
    meta["payload"]["history_mode"] = serde_json::json!("paginated");
    meta["payload"]["subagent_history_start_ordinal"] = serde_json::json!(3);
    meta["ordinal"] = serde_json::json!(0);
    for (index, line) in child_lines.iter_mut().enumerate() {
        line["ordinal"] = serde_json::json!(index + 3);
    }
    let rollout_record = |ordinal: usize, kind: &str, payload: serde_json::Value| {
        serde_json::json!({
            "timestamp": "2026-01-02T00:00:01Z",
            "ordinal": ordinal,
            "type": kind,
            "payload": payload,
        })
    };
    let inherited_response = rollout_record(
        /*ordinal*/ 1,
        "response_item",
        serde_json::json!({
            "type": "message",
            "role": "user",
            "content": [{
                "type": "input_text",
                "text": "parent-only paginated history",
            }],
        }),
    );
    let inherited_event = rollout_record(
        /*ordinal*/ 2,
        "event_msg",
        serde_json::json!({
            "type": "user_message",
            "message": "parent-only paginated history",
            "kind": "plain",
        }),
    );
    let lines = std::iter::once(meta)
        .chain([inherited_response, inherited_event])
        .chain(child_lines)
        .chain([
            rollout_record(
                /*ordinal*/ 5,
                "event_msg",
                serde_json::json!({
                    "type": "task_started",
                    "turn_id": "child-visible-turn",
                    "model_context_window": null,
                }),
            ),
            rollout_record(
                /*ordinal*/ 6,
                "event_msg",
                serde_json::json!({
                    "type": "item_completed",
                    "thread_id": child_thread_id,
                    "turn_id": "child-visible-turn",
                    "item": {
                        "type": "UserMessage",
                        "id": "child-visible-user",
                        "content": [{
                            "type": "text",
                            "text": "child-only paginated history",
                        }],
                    },
                }),
            ),
        ])
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(child_rollout_path, format!("{lines}\n"))?;
    let (mut app_server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;

    let resumed = app_server
        .resume_thread(
            &app.local_settings,
            app.config.clone(),
            child_thread_id,
            crate::app_server_session::ResumeModelSettings::RestoreFromThread,
        )
        .await?;
    let child_turn_page = app_server
        .thread_turns_page(
            child_thread_id,
            /*cursor*/ None,
            crate::app_server_session::INITIAL_HISTORY_TURN_LIMIT,
        )
        .await?;
    let child_item_page = app_server
        .thread_items_page(
            child_thread_id,
            /*turn_id*/ None,
            /*cursor*/ None,
            /*limit*/ 16,
        )
        .await?;
    let [child_turn] = child_turn_page.data.as_slice() else {
        panic!("paginated subagent should expose exactly one child turn");
    };
    let [child_entry] = child_item_page.data.as_slice() else {
        panic!("paginated subagent should expose exactly one child message");
    };
    let ThreadItemPayload::UserMessage { content, .. } = &child_entry.item.payload else {
        panic!("paginated subagent should expose its child user message");
    };
    assert_eq!(resumed.session.thread_id, child_thread_id);
    assert_eq!(child_entry.turn_id, child_turn.id);
    assert_eq!(
        content,
        &[UserInput::Text {
            text: "child-only paginated history".to_string(),
            text_elements: Vec::new(),
        }],
    );
    assert_eq!(
        resumed
            .turns
            .iter()
            .flat_map(Turn::item_payloads)
            .collect::<Vec<_>>(),
        vec![&child_entry.item.payload],
    );

    let cells = crate::thread_transcript::load_session_transcript(
        &mut app_server,
        child_thread_id,
        crate::thread_transcript::RawReasoningVisibility::Hidden,
        Some(&app.config),
    )
    .await?;
    let visible_history = cells
        .iter()
        .map(|cell| lines_to_single_string(&cell.display_lines(/*width*/ 80)))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(visible_history.contains("child-only paginated history"));
    assert!(!visible_history.contains("parent-only paginated history"));
    assert!(
        recorded_params(&requests, "thread/read")
            .iter()
            .all(|params| params["includeTurns"] != true)
    );

    app_server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test]
async fn managed_worktree_transitions_bind_owner_and_preserve_only_fork_history() -> Result<()> {
    use crate::app_event::ManagedWorktreeMode;
    use std::fs;
    use std::process::Command;

    let (mut app, mut events, _op_rx) = make_test_app_with_channels().await;
    let root = tempdir()?;
    let home = dunce::canonicalize(root.path())?.join("home");
    let source = dunce::canonicalize(root.path())?.join("source");
    let project_pool = dunce::canonicalize(root.path())?.join("project-pool");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(source.join(".codex"))?;
    fs::write(
        home.join("config.toml"),
        "[features]\nworktrees = true\napi_key_model_discovery = true\n",
    )?;
    crate::legacy_core::config::set_project_trust_level(
        &home,
        &source,
        codex_protocol::config_types::TrustLevel::Trusted,
    )
    .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?;
    let destination = format!(
        r#"developer_instructions = "committed policy"
model = "gpt-5.2"
model_reasoning_effort = "high"
[desktop]
git-worktree-root = {}
"#,
        toml::Value::String(project_pool.display().to_string()),
    );
    fs::write(source.join(".codex/config.toml"), destination)?;
    fs::write(source.join("AGENTS.md"), "committed worktree instructions")?;
    for args in [
        vec!["init", "--quiet"],
        vec!["add", "."],
        vec!["commit", "--quiet", "--no-gpg-sign", "-m", "initial"],
    ] {
        let result = Command::new("git")
            .current_dir(&source)
            .args([
                "-c",
                "user.name=Worktree Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::write(
        source.join(".codex/config.toml"),
        r#"developer_instructions = "dirty policy"
model = "gpt-5.4"
model_reasoning_effort = "low"
"#,
    )?;
    fs::write(source.join("AGENTS.md"), "dirty source instructions")?;
    app.config.codex_home = home.clone().abs();
    app.config.sqlite = SqliteConfig::new_for_testing(home.clone().abs());
    app.config.cwd = source.clone().abs();
    app.harness_overrides.permission_profile = Some(PermissionProfile::workspace_write());
    app.config = app.rebuild_config_for_cwd(source.clone()).await?;
    app.configure_test_session_quiet(test_thread_session(ThreadId::new(), source.clone()));
    let (mut server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    app.start_fresh_session(
        &mut tui,
        &mut server,
        FreshSessionStart::PreserveCurrentView(None),
        /*initial_user_message*/ None,
        /*new_thread_name*/ None,
    )
    .await;
    assert_eq!(
        (
            app.thread_ledger.current().chat_widget.current_model(),
            app.config.model_provider_id.as_str(),
            app.thread_ledger.current().chat_widget.current_reasoning_effort()
        ),
        ("gpt-5.4", "openai", Some(ReasoningEffortConfig::Low))
    );
    // Provider selection belongs to host config, not project config.
    let gateway = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path("/v1/models"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_json(crate::test_support::provider_catalog("gateway-model")?),
        )
        .mount(&gateway)
        .await;
    let host_config = home.join("config.toml");
    let contents = fs::read_to_string(&host_config)?;
    fs::write(
        host_config,
        format!(
            r#"model_provider = "gateway"
{contents}
[model_providers.gateway]
name = "Gateway"
base_url = "{url}/v1"
model_catalog_url = "{url}/v1/models"
experimental_bearer_token = "test"
"#,
            url = gateway.uri(),
        ),
    )?;
    let original = app.thread_ledger.current_mut().chat_widget.thread_id().expect("original thread");
    server.thread_inject_items(original, vec![serde_json::from_value(serde_json::json!({
        "type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "managed fork history"}]
    }))?]).await?;
    let manager = codex_worktree::WorktreeManager::new(
        codex_worktree::WorktreeSettings::for_cli(&home, /*desktop*/ None)
            .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?,
    );
    let mut browser_entries = Vec::new();
    requests.lock().expect("request recorder lock").clear();
    crate::boxed_future!(app.handle_event(
        &mut tui,
        &mut server,
        AppEvent::StartManagedWorktree {
            mode: ManagedWorktreeMode::Fork,
            name: None,
        },
    ))
    .await?;
    complete_managed_worktree_creation(&mut app, &mut tui, &mut server, &mut events).await?;
    assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_id(), Some(original));
    assert!(recorded_params(&requests, "thread/fork").is_empty());
    let unused = manager
        .list(&source)
        .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?
        .pop()
        .expect("unused checkout");
    browser_entries.push(crate::worktree_browser::Entry {
        root: unused.root.clone(),
        cwd: unused.cwd.clone(),
        owner: crate::worktree_browser::Owner::None,
    });
    assert_eq!(
        manager
            .owner(&unused.root)
            .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?,
        None
    );
    let error = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|event| match event {
            AppEvent::InsertHistoryCell(cell) => {
                Some(lines_to_single_string(&cell.display_lines(/*width*/ 500)))
            }
            _ => None,
        })
        .find(|message| message.contains("Cannot fork into this worktree"))
        .expect("fork refusal");
    let (_, with_path) = error
        .split_once("An unused checkout was created at ")
        .expect("checkout marker");
    let (path, _) = with_path
        .split_once("; remove it with")
        .expect("cleanup marker");
    insta::assert_snapshot!(error.replace(path, "<CHECKOUT>"), @"■ Cannot fork into this worktree because developer instructions differ. Start a new conversation instead. An unused checkout was created at <CHECKOUT>; remove it with `git worktree remove <checkout-path>` from the source repository.");
    let retained = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|event| match event {
            AppEvent::InsertHistoryCell(cell) => {
                Some(lines_to_single_string(&cell.display_lines(/*width*/ 500)))
            }
            _ => None,
        })
        .find(|message| message.contains("A checkout was retained at"))
        .expect("post-allocation recovery message");
    let (_, with_path) = retained
        .split_once("A checkout was retained at ")
        .expect("retained checkout marker");
    let (path, _) = with_path
        .split_once("; remove it with")
        .expect("retained checkout cleanup marker");
    assert_eq!(
        dunce::canonicalize(path)?,
        dunce::canonicalize(&unused.root)?
    );
    assert!(retained.contains("git worktree remove <checkout-path>"));
    fs::write(
        source.join(".codex/config.toml"),
        r#"developer_instructions = "committed policy"
[features]
terminal_visualization_instructions = true
"#,
    )?;
    app.config = app.rebuild_config_for_cwd(source.clone()).await?;
    requests.lock().expect("request recorder lock").clear();
    crate::boxed_future!(app.handle_event(
        &mut tui,
        &mut server,
        AppEvent::StartManagedWorktree {
            mode: ManagedWorktreeMode::Fork,
            name: None,
        },
    ))
    .await?;
    complete_managed_worktree_creation(&mut app, &mut tui, &mut server, &mut events).await?;
    assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_id(), Some(original));
    assert!(recorded_params(&requests, "thread/fork").is_empty());
    let feature_mismatch_checkout = manager
        .list(&source)
        .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?
        .into_iter()
        .find(|checkout| checkout.cwd != unused.cwd)
        .expect("feature mismatch leaves an unused checkout");
    browser_entries.push(crate::worktree_browser::Entry {
        root: feature_mismatch_checkout.root,
        cwd: feature_mismatch_checkout.cwd,
        owner: crate::worktree_browser::Owner::None,
    });
    while events.try_recv().is_ok() {}
    crate::boxed_future!(app.handle_event(
        &mut tui,
        &mut server,
        AppEvent::StartManagedWorktree {
            mode: ManagedWorktreeMode::New,
            name: None,
        },
    ))
    .await?;
    assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_id(), Some(original));
    drain_managed_worktree_start(&mut app, &mut server).await;
    assert!(app.dispatcher.managed_worktree_creation);
    let created = loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await?
            .ok_or_else(|| color_eyre::eyre::eyre!("worktree completion channel closed"))?;
        if let AppEvent::ManagedWorktreeCreated(created) = event {
            break created;
        }
    };
    let stale_checkout = created
        .result
        .as_ref()
        .expect("created checkout")
        .1
        .root
        .clone();
    let stale_cwd = created
        .result
        .as_ref()
        .expect("created checkout")
        .1
        .cwd
        .clone();
    app.bind_task_root(ThreadId::new());
    crate::boxed_future!(app.handle_event(
        &mut tui,
        &mut server,
        AppEvent::ManagedWorktreeCreated(created),
    ))
    .await?;
    let created = app
        .dispatcher.managed_worktree_created
        .take()
        .expect("deferred checkout completion");
    app.finish_managed_worktree(*created).await;
    app.bind_task_root(original);
    assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_id(), Some(original));
    assert!(!app.dispatcher.managed_worktree_creation);
    let stale_error = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|event| match event {
            AppEvent::InsertHistoryCell(cell) => {
                Some(lines_to_single_string(&cell.display_lines(/*width*/ 500)))
            }
            _ => None,
        })
        .find(|message| message.contains("A checkout was retained at"))
        .expect("stale creation recovery message");
    assert!(stale_error.contains(&stale_checkout.display().to_string()));
    assert!(stale_error.contains("git worktree remove <checkout-path>"));
    assert_eq!(
        manager
            .owner(&stale_checkout)
            .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?,
        None
    );
    browser_entries.push(crate::worktree_browser::Entry {
        root: stale_checkout,
        cwd: stale_cwd,
        owner: crate::worktree_browser::Owner::None,
    });
    // Only a fresh checkout should replace the committed model with the gateway default.
    server.catalogs.bootstrap_provider = Some("gateway".into());
    // Another client can move the active chat while the app still caches the previous cwd.
    app.config.cwd = home.clone().abs();
    // Only the dirty source names this profile. The checkout uses its committed settings.
    app.harness_overrides.permission_profile = None;
    fs::write(
        source.join(".codex/config.toml"),
        "default_permissions = 'server-only'\n",
    )?;
    for mode in [ManagedWorktreeMode::New, ManagedWorktreeMode::Fork] {
        requests.lock().expect("request recorder lock").clear();
        let previous = app.thread_ledger.current_mut().chat_widget.thread_id();
        let previous_rollout = app.thread_ledger.current_mut().chat_widget.rollout_path().expect("previous rollout");
        crate::boxed_future!(app.handle_event(
            &mut tui,
            &mut server,
            AppEvent::StartManagedWorktree {
                mode,
                name: Some(format!("{mode:?} worktree")),
            },
        ))
        .await?;
        complete_managed_worktree_creation(&mut app, &mut tui, &mut server, &mut events).await?;
        let replacement = app.thread_ledger.current_mut().chat_widget.thread_id().expect("replacement thread");
        assert_ne!(Some(replacement), previous);
        assert_eq!(
            app.thread_ledger.current_mut().chat_widget.thread_name(),
            Some(format!("{mode:?} worktree"))
        );
        let cwd = app.config.cwd.as_path().canonicalize()?;
        let checkouts = manager
            .list(&source)
            .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?;
        let checkout = checkouts
            .iter()
            .find(|checkout| checkout.cwd.canonicalize().ok().as_ref() == Some(&cwd))
            .expect("managed checkout");
        browser_entries.push(crate::worktree_browser::Entry {
            root: checkout.root.clone(),
            cwd: checkout.cwd.clone(),
            owner: crate::worktree_browser::Owner::Unavailable(replacement),
        });
        assert!(checkout.root.starts_with(home.join("worktrees")));
        assert!(!project_pool.exists());
        assert_eq!(
            manager
                .owner(&checkout.root)
                .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?,
            Some(replacement.to_string())
        );
        assert_eq!(
            app.config.developer_instructions.as_deref(),
            Some("committed policy")
        );
        assert_eq!(
            fs::read_to_string(checkout.cwd.join("AGENTS.md"))?,
            "committed worktree instructions"
        );
        let fork = matches!(mode, ManagedWorktreeMode::Fork);
        let method = if fork { "thread/fork" } else { "thread/start" };
        let params = recorded_params(&requests, method);
        assert_eq!(params.len(), 1);
        assert_eq!(
            [
                params[0]["model"].as_str(),
                params[0]["modelProvider"].as_str(),
                params[0]["config"]["model_reasoning_effort"].as_str(),
            ],
            if fork {
                [Some("gpt-5.2"), Some("gateway"), Some("high")]
            } else {
                [Some("gateway-model"), Some("gateway"), Some("medium")]
            }
        );
        assert_eq!(app.config.model_provider_id, "gateway");
        // Injection flushes and materializes a new thread's otherwise lazy rollout.
        server.thread_inject_items(replacement, vec![serde_json::from_value(serde_json::json!({
            "type": "message", "role": "assistant", "content": [{"type": "output_text", "text": format!("replacement persistence probe {mode:?}")}]
        }))?]).await?;
        let rollout = app.thread_ledger.current_mut().chat_widget.rollout_path().expect("replacement rollout");
        let mut history = fs::read(&rollout)?;
        let metadata = codex_rollout::read_session_meta_line(&rollout).await?;
        assert_eq!(metadata.meta.history_base.is_some(), fork);
        if let Some(base) = metadata.meta.history_base {
            assert!(fork, "New must not inherit history");
            assert_eq!(Some(base.thread_id), previous);
            let parent = fs::read(&previous_rollout)?;
            history.extend_from_slice(
                parent
                    .get(..usize::try_from(base.end_byte_offset)?)
                    .expect("valid inherited prefix"),
            );
        }
        let history = String::from_utf8(history)?;
        assert!(!history.contains("managed fork history"));
        if fork {
            assert!(history.contains("replacement persistence probe New"));
        }
        let attached = server
            .thread_read(replacement, /*include_turns*/ false)
            .await?;
        assert_eq!(attached.cwd.as_path().canonicalize()?, cwd);
    }
    browser_entries.sort_by(|left, right| left.cwd.cmp(&right.cwd));
    let nested = source.join("browser-only");
    fs::create_dir(&nested)?;
    assert_eq!(
        crate::worktree_browser::list(home.clone(), nested)
            .await
            .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?,
        browser_entries
    );
    let unowned = manager
        .create(&codex_worktree::CreateWorktree {
            source_cwd: source.clone(),
            base: None,
        })
        .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?;
    browser_entries.push(crate::worktree_browser::Entry {
        root: unowned.root.clone(),
        cwd: unowned.cwd.clone(),
        owner: crate::worktree_browser::Owner::None,
    });
    browser_entries.sort_by(|left, right| left.cwd.cmp(&right.cwd));
    for owner in [None, Some("not-a-thread-uuid")] {
        if let Some(owner) = owner {
            manager
                .bind_thread(&unowned.root, owner)
                .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?;
        }
        assert_eq!(
            crate::worktree_browser::list(home.clone(), source.clone())
                .await
                .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?,
            browser_entries
        );
    }
    let missing_owner = ThreadId::new();
    let missing_checkout = manager
        .create(&codex_worktree::CreateWorktree {
            source_cwd: source.clone(),
            base: None,
        })
        .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?;
    manager
        .bind_thread(&missing_checkout.root, &missing_owner.to_string())
        .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?;
    let (browser_tx, mut browser_rx) = tokio::sync::mpsc::unbounded_channel();
    crate::worktree_browser::fetch(
        crate::worktree_browser::Request {
            id: uuid::Uuid::new_v4(),
            cwd: source.clone(),
            thread_id: Some(original),
        },
        home.clone(),
        server.request_handle(),
        crate::app_event_sender::AppEventSender::new(browser_tx),
    );
    let Some(AppEvent::ManagedWorktreesLoaded {
        result: Ok(entries),
        ..
    }) = tokio::time::timeout(
        std::time::Duration::from_secs(/*secs*/ 5),
        browser_rx.recv(),
    )
    .await?
    else {
        panic!("browser must return annotated worktrees");
    };
    assert_eq!(
        entries
            .iter()
            .find(|entry| entry.root == missing_checkout.root)
            .map(|entry| &entry.owner),
        Some(&crate::worktree_browser::Owner::Unavailable(missing_owner))
    );
    app.start_fresh_session(
        &mut tui,
        &mut server,
        FreshSessionStart::PreserveCurrentView(None),
        /*initial_user_message*/ None,
        /*new_thread_name*/ None,
    )
    .await;
    let unsaved = app.thread_ledger.current_mut().chat_widget.thread_id().expect("unsaved thread");
    let path = app.thread_ledger.current_mut().chat_widget.rollout_path();
    assert!(path.is_none_or(|path| !rollout_path_is_resumable(&path)));
    let completed = test_turn("completed-unsaved-turn", TurnStatus::Completed, Vec::new());
    app.thread_ledger.channels[&unsaved]
        .store
        .lock()
        .await
        .set_turns(vec![completed]);
    let extra = dunce::canonicalize(root.path())?.join("shared");
    fs::create_dir(&extra)?;
    for mode in [ManagedWorktreeMode::Fork, ManagedWorktreeMode::New] {
        if mode == ManagedWorktreeMode::New {
            app.harness_overrides.additional_writable_roots = vec![extra.clone()];
            app.threads.overview.requested_permission_profiles.insert(
                unsaved,
                PermissionProfileSelection {
                    profile_id: ":workspace".into(),
                    approval_policy: None,
                    approvals_reviewer: None,
                    display_label: "Workspace".into(),
                },
            );
        }
        requests.lock().expect("request recorder lock").clear();
        crate::boxed_future!(app.handle_event(
            &mut tui,
            &mut server,
            AppEvent::StartManagedWorktree { mode, name: None },
        ))
        .await?;
        drain_managed_worktree_start(&mut app, &mut server).await;
        let is_new = mode == ManagedWorktreeMode::New;
        if is_new {
            complete_managed_worktree_creation(&mut app, &mut tui, &mut server, &mut events)
                .await?;
        }
        assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_id() != Some(unsaved), is_new);
        if is_new {
            assert_eq!(
                recorded_params(&requests, "thread/start")[0]["runtimeWorkspaceRoots"],
                serde_json::json!([app.config.cwd, extra])
            );
        }
        assert_eq!(recorded_params(&requests, "thread/fork").len(), 0);
    }
    let saved_owner = entries
        .iter()
        .find_map(|entry| match &entry.owner {
            crate::worktree_browser::Owner::Resumable(thread) => Some(thread.clone()),
            _ => None,
        })
        .expect("browser should resolve a saved owner");
    // Archive stops the writer; unarchive leaves a stored thread eligible for compression.
    server.thread_archive(saved_owner.id).await?;
    let saved_path = server
        .thread_unarchive(saved_owner.id)
        .await?
        .path
        .expect("saved rollout path");
    fs::OpenOptions::new()
        .write(true)
        .open(&saved_path)?
        .set_times(std::fs::FileTimes::new().set_modified(
            std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 60 * 60),
        ))?;
    codex_rollout::spawn_rollout_compression_worker(
        home.clone(),
        codex_rollout::RolloutCompressionTrigger::Startup,
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while saved_path.exists() || !saved_path.with_extension("jsonl.zst").is_file() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await?;
    let (browser_tx, mut browser_rx) = tokio::sync::mpsc::unbounded_channel();
    crate::worktree_browser::fetch(
        crate::worktree_browser::Request {
            id: uuid::Uuid::new_v4(),
            cwd: source.clone(),
            thread_id: Some(original),
        },
        home.clone(),
        server.request_handle(),
        crate::app_event_sender::AppEventSender::new(browser_tx),
    );
    let Some(AppEvent::ManagedWorktreesLoaded {
        result: Ok(compressed_entries),
        ..
    }) = tokio::time::timeout(std::time::Duration::from_secs(10), browser_rx.recv()).await?
    else {
        panic!("browser must return compressed owner metadata");
    };
    assert!(compressed_entries.iter().any(|entry| matches!(
        &entry.owner,
        crate::worktree_browser::Owner::Resumable(thread) if thread.id == saved_owner.id
    )));
    server.thread_archive(saved_owner.id).await?;
    let (browser_tx, mut browser_rx) = tokio::sync::mpsc::unbounded_channel();
    crate::worktree_browser::fetch(
        crate::worktree_browser::Request {
            id: uuid::Uuid::new_v4(),
            cwd: source.clone(),
            thread_id: Some(original),
        },
        home,
        server.request_handle(),
        crate::app_event_sender::AppEventSender::new(browser_tx),
    );
    let Some(AppEvent::ManagedWorktreesLoaded {
        result: Ok(entries),
        ..
    }) = tokio::time::timeout(
        std::time::Duration::from_secs(/*secs*/ 10),
        browser_rx.recv(),
    )
    .await?
    else {
        panic!("browser must return archived owner metadata");
    };
    assert!(entries.iter().any(|entry| matches!(
        &entry.owner,
        crate::worktree_browser::Owner::Archived(thread) if thread.id == saved_owner.id
    )));
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[test]
fn changing_directory_preserves_project_trust_permissions_history_and_hooks() -> Result<()> {
    run_embedded_tui_scenario("tui-change-directory", change_directory_scenario)
}

fn run_embedded_tui_scenario(
    name: &str,
    scenario: impl AsyncFnOnce() -> Result<()> + Send + 'static,
) -> Result<()> {
    // The TUI and embedded app-server load full configurations on the same test thread.
    const TEST_STACK_SIZE_BYTES: usize = 16 * 1024 * 1024;
    std::thread::Builder::new()
        .name(name.to_owned())
        .stack_size(TEST_STACK_SIZE_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(boxed_future!(scenario()))
        })?
        .join()
        .expect("embedded TUI test thread panicked")
}

async fn change_directory_scenario() -> Result<()> {
    use codex_protocol::config_types::TrustLevel as T;
    use serde_json::json;
    use std::fs;

    let (mut app, mut events, _op_rx) = make_test_app_with_channels().await;
    let codex_home = tempdir()?;
    app.config.codex_home = codex_home.path().to_path_buf().abs();
    app.config.sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
    app.harness_overrides.permission_profile = Some(PermissionProfile::workspace_write());
    // The server must support workspace-write for the denied override case below.
    fs::write(
        codex_home.path().join("config.toml"),
        "windows.sandbox = 'unelevated'\n",
    )?;
    let names = ["root", "trusted", "unknown", "untrusted", "p", "failure"];
    let [current, trusted, unknown, untrusted, mismatch, failed] =
        names.map(|name| codex_home.path().join(name));
    fs::create_dir_all(&current)?;
    for directory in [&trusted, &unknown, &untrusted, &mismatch, &failed] {
        fs::create_dir_all(directory.join(".codex"))?;
        fs::write(directory.join(".codex/config.toml"), "")?;
    }
    let contents = "developer_instructions = \"destination policy\"\nmodel_reasoning_effort = \"high\"\napproval_policy = \"on-request\"\n[tui]\ntheme = \"dracula\"\nmouse_scroll_speed = 1.75\n[tui.keymap.global]\nopen_transcript = \"f12\"";
    fs::write(trusted.join(".codex/config.toml"), contents)?;
    let agents = trusted.join("AGENTS.md");
    fs::write(&agents, "Follow destination project instructions.")?;
    let hooks = r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"x"}]}]}}"#;
    fs::write(trusted.join(".codex/hooks.json"), hooks)?;
    let contents = "default_permissions = \"dev\"\n[permissions.dev.filesystem]\n\":root\" = \"write\"\n[tui.keymap.global]\nopen_transcript = \"ctrl-l\"";
    fs::write(mismatch.join(".codex/config.toml"), contents)?;
    let requirements = codex_home.path().join("requirements.toml");
    let rules = "allowed_approval_policies=[\"untrusted\"]\nallowed_sandbox_modes=[\"read-only\"]";
    fs::write(&requirements, rules)?;
    fs::create_dir_all(unknown.join(".codex"))?;
    for dir in [&trusted, &untrusted, &mismatch, &failed] {
        let trust = [T::Trusted, T::Untrusted][usize::from(dir == &untrusted)];
        crate::legacy_core::config::set_project_trust_level(codex_home.path(), dir, trust)
            .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?;
    }
    app.config.cwd = current.clone().abs();
    app.configure_test_session_quiet(test_thread_session(ThreadId::new(), current.clone()));
    let unloaded = create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "Saved agent")?;
    let (no_list, nick, role, runtime, background) = (None, None, None, None, Some("background"));
    let (mut server, requests, proxy) =
        start_recording_app_server(&app.config, no_list, background).await?;
    let (rec, plain, req) = (recorded_params, crate::key_hint::plain, &requests);
    let mut tui = crate::tui::test_support::make_test_tui()?;
    app.start_fresh_session(
        &mut tui,
        &mut server,
        FreshSessionStart::PreserveCurrentView(None),
        /*initial_user_message*/ None,
        Some("Previous project".to_string()),
    )
    .await;
    let original = app.thread_ledger.current_mut().chat_widget.thread_id().expect("original thread");
    let rollout = app.thread_ledger.current_mut().chat_widget.rollout_path().expect("original rollout");
    let json = r#"{"type":"message","role":"assistant","content":[{"type":"output_text","text":"saved history"}]}"#;
    let item = serde_json::from_str(json)?;
    server.thread_inject_items(original, vec![item]).await?;
    let tracked = server.start_thread(&app.config).await?;
    let (child, capacity) = (tracked.session.thread_id, THREAD_EVENT_CHANNEL_CAPACITY);
    let channel = ThreadEventChannel::new_with_session(capacity, tracked.session, tracked.turns);
    app.thread_ledger.channels.insert(child, channel);
    app.agents_mut()
        .upsert(child, nick, role, /*is_closed*/ false);
    let store = app.thread_ledger.channels[&child].store.clone();
    let config_path = codex_home.path().join("config.toml");
    let original_user_config = fs::read_to_string(&config_path).ok();
    let (local, url) = (app.environment_manager.clone(), Some("ws://[::1]".into()));
    let remote = Arc::new(EnvironmentManager::create_for_tests(url, runtime).await);
    let mut history = || {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                AppEvent::InsertHistoryCell(cell) => Some(cell),
                _ => None,
            })
            .map(|cell| lines_to_single_string(&cell.transcript_lines(/*width*/ 200)))
            .collect::<Vec<_>>()
    };
    let change = |thread_id, path: &str| AppEvent::ChangeWorkingDirectory {
        thread_id,
        requested_cwd: path.into(),
    };
    let mut stale_config = app.rebuild_config_for_cwd(untrusted.clone()).await?;
    stale_config.active_project.trust_level = None;
    app.app_server_target = crate::AppServerTarget::Embedded;
    history();
    assert!(
        app.confirm_directory_trust(
            &mut tui,
            &mut server,
            &mut stale_config,
            &untrusted,
            crate::onboarding::DirectoryTrustOptions {
                cancel: Some(crate::onboarding::TrustCancelAction::CurrentTask),
                ..Default::default()
            },
            /*startup_draft*/ None,
        )
        .await
        .is_err()
    );
    assert_snapshot!(history().join(""), @"■ Unable to check folder trust: Folder trust changed. Reopen the destination with its restricted settings.");
    app.app_server_target = crate::AppServerTarget::Embedded;
    for (path, kind, expected) in [
        ("missing", "local", "Cannot access directory"),
        ("../config.toml", "local", "Not a directory"),
        (r"C:\bad", "workspace", "not supported for remote"),
        ("~", "executor", "not supported for remote"),
        ("../trusted", "stale", "requires an idle primary session"),
        ("../trusted", "running", "another agent is running"),
        ("../trusted", "active", "another agent is running"),
        ("../trusted", "mcp", "inventory is still loading"),
        ("../unknown", "main", "background terminal"),
        ("../unknown", "child", "background terminal"),
        ("../trusted", "approval", "approval policy override"),
        ("../trusted", "profile", "permission profile override"),
        ("../trusted", "reviewer", "reviewer"),
        ("../trusted", "standalone_reviewer", "reviewer"),
        ("../p", "named", "different settings"),
        ("../failure", "sandbox", "different settings"),
        ("../failure", "sandbox_mode", "different settings"),
        ("../trusted", "legacy", "different settings"),
        (
            "../trusted",
            "restored",
            "Permission profile cannot be preserved",
        ),
        ("../p", "keymap", "open_transcript"),
    ] {
        app.config.approvals_reviewer = ApprovalsReviewer::User;
        if matches!(kind, "reviewer" | "standalone_reviewer") {
            app.config.approvals_reviewer = ApprovalsReviewer::AutoReview;
            fs::write(&requirements, "allowed_approvals_reviewers = [\"user\"]")?;
        }
        app.agents_mut().set_running(child, kind == "running");
        store.lock().await.active_turn_id = (kind == "active").then(|| "active".into());
        app.loader_overrides.system_requirements_path = matches!(
            kind,
            "approval" | "profile" | "reviewer" | "standalone_reviewer"
        )
        .then_some(requirements.clone());
        app.runtime_approvals_reviewer_override =
            matches!(kind, "reviewer" | "standalone_reviewer")
                .then_some(ApprovalsReviewer::AutoReview);
        app.harness_overrides.permission_profile =
            (kind != "named").then_some(PermissionProfile::workspace_write());
        app.runtime_approval_policy_override = (kind == "approval").then_some(
            RuntimeApprovalPolicyOverride::Explicit(AskForApproval::OnRequest),
        );
        let mut profile = RuntimePermissionProfileOverride::from_config(&app.config);
        profile.active_permission_profile =
            (kind == "named").then(|| ActivePermissionProfile::new("dev"));
        if kind == "restored" {
            profile.permission_profile = PermissionProfile::workspace_write_with(
                &[failed.clone().abs()],
                codex_protocol::permissions::NetworkSandboxPolicy::Restricted,
                /*exclude_tmpdir_env_var*/ false,
                /*exclude_slash_tmp*/ false,
            );
            profile.turn_override = RuntimePermissionProfileTurnOverride::Preserve;
        }
        app.runtime_permission_profile_override =
            matches!(kind, "profile" | "reviewer" | "named" | "restored").then_some(profile);
        app.app_server_target = crate::AppServerTarget::Embedded;
        if matches!(kind, "sandbox" | "sandbox_mode") {
            app.harness_overrides.permission_profile = None;
            if kind == "sandbox" {
                app.harness_overrides.sandbox_mode = Some(SandboxMode::WorkspaceWrite);
            } else {
                app.cli_kv_overrides
                    .push(("sandbox_mode".into(), "workspace-write".into()));
            }
            let launch = app.rebuild_config_for_cwd(current.clone()).await?;
            app.prepare_fresh_permission_overrides(Some(&launch));
            fs::write(
                failed.join(".codex/config.toml"),
                "sandbox_workspace_write.network_access = true",
            )?;
        }
        if kind == "legacy" {
            app.cli_kv_overrides.push((
                "sandbox_workspace_write.network_access".into(),
                false.into(),
            ));
            let launch = app.rebuild_config_for_cwd(current.clone()).await?;
            app.cli_kv_overrides.pop();
            app.prepare_fresh_permission_overrides(Some(&launch));
            app.harness_overrides.permission_profile = Some(PermissionProfile::Disabled);
        }
        if kind == "workspace" {
            app.app_server_target = crate::AppServerTarget::Embedded;
        }
        app.environment_manager = [&local, &remote][usize::from(kind == "executor")].clone();
        requests.lock().expect("request recorder lock").clear();
        if kind == "mcp" {
            let loading = history_cell::new_mcp_inventory_loading;
            app.thread_ledger.current_mut().transcript_cells
                .push(Arc::new(loading(/*animations_enabled*/ false)));
        } else if kind == "child" {
            app.thread_ledger.channels.remove(&child);
        }
        if kind == "legacy" {
            tui.pause_events();
            app.new_agents_overview_session(&mut tui, &mut server, Some(trusted.clone()))
                .await?;
            assert!(recorded_params(&requests, "thread/start").is_empty());
            history();
        }
        let thread_id = [original, ThreadId::new()][usize::from(kind == "stale")];
        app.handle_event(&mut tui, &mut server, change(thread_id, path))
            .await?;
        if let Some(pending) = app.dispatcher.working_directory_change.take() {
            Box::pin(app.finish_working_directory_change(&mut tui, &mut server, pending)).await;
        }
        if matches!(kind, "sandbox" | "sandbox_mode") {
            app.harness_overrides.sandbox_mode = None;
            if kind == "sandbox_mode" {
                app.cli_kv_overrides.pop();
            }
            fs::write(failed.join(".codex/config.toml"), "")?;
        }
        assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_id(), Some(original));
        assert_eq!(app.config.cwd, current.clone().abs());
        assert!(app.runtime_working_directory_override.is_none());
        assert!(
            recorded_params(&requests, "thread/start").is_empty(),
            "{kind}"
        );
        assert!(
            recorded_params(&requests, "thread/fork").is_empty(),
            "{kind}"
        );
        let listed = recorded_params(&requests, "thread/backgroundTerminals/list");
        let mut ids = listed.iter().zip([original, child]);
        assert!(ids.all(|(p, id)| p["threadId"] == id.to_string()));
        assert_eq!(fs::read_to_string(&config_path).ok(), original_user_config);
        let output = history().join("");
        if kind == "mcp" {
            assert_snapshot!(output, @"■ MCP inventory is still loading.");
        } else if matches!(kind, "main" | "child") {
            let blocker = if kind == "main" { original } else { child };
            insta::allow_duplicates! {
                assert_snapshot!(output.replace(&blocker.to_string(), "<thread>"), @"■ A background terminal (session 42) in thread <thread> prevents changing the working directory.");
            }
        } else if kind == "restored" {
            assert_snapshot!(output, @"■ Permission profile cannot be preserved by /cd.");
        }
        assert!(output.contains(expected), "{kind}: {output}");
        app.clear_committed_mcp_inventory_loading();
    }
    let tracked = server.start_thread(&app.config).await?;
    let closed = tracked.session.thread_id;
    let channel = ThreadEventChannel::new_with_session(
        THREAD_EVENT_CHANNEL_CAPACITY,
        tracked.session,
        tracked.turns,
    );
    app.thread_ledger.channels.insert(closed, channel);
    app.agents_mut().mark_closed(child);
    for has_stale_replay_turn in [false, true] {
        app.agents_mut().upsert(
            closed, /*agent_nickname*/ None, /*agent_role*/ None,
            /*is_closed*/ false,
        );
        let channel = app
            .thread_ledger
            .channels
            .get_mut(&closed)
            .expect("channel");
        channel.store.lock().await.set_turns(vec![test_turn(
            "stale-turn",
            TurnStatus::InProgress,
            Vec::new(),
        )]);
        if has_stale_replay_turn {
            channel.mark_replay_only();
            app.agents_mut().mark_closed(closed);
        } else {
            app.enqueue_thread_notification(closed, thread_closed_notification(closed))
                .await?;
        }
        requests.lock().expect("request recorder lock").clear();
        app.change_working_directory(&mut tui, &mut server, failed.clone().abs())
            .await;
        assert_eq!(
            recorded_params(&requests, "thread/backgroundTerminals/list"),
            vec![json!({"threadId": original.to_string(), "cursor": null, "limit": 1})],
        );
        let output = history().join("");
        insta::allow_duplicates! {
            assert_snapshot!(output, @"■ Failed to change: thread/fork failed during TUI bootstrap: thread/fork failed: forced thread/name/set failure (code -32603)");
        }
    }
    app.agents_mut().upsert(
        child, /*agent_nickname*/ None, /*agent_role*/ None, /*is_closed*/ false,
    );
    app.set_approvals_reviewer_in_app_and_widget(ApprovalsReviewer::AutoReview);
    app.runtime_approvals_reviewer_override = Some(ApprovalsReviewer::AutoReview);
    app.runtime_permission_profile_override =
        Some(RuntimePermissionProfileOverride::from_config(&app.config));
    for (path, expected) in [(&failed, 0), (&trusted, 2)] {
        requests.lock().expect("request recorder lock").clear();
        app.change_working_directory(&mut tui, &mut server, path.clone().abs())
            .await;
        assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_id(), Some(original));
        assert_eq!(app.config.cwd, current.clone().abs());
        assert_eq!(rec(&requests, "thread/unsubscribe").len(), expected);
        assert!(history().join("").contains("change"));
    }
    let removed = recorded_params(&requests, "thread/unsubscribe");
    let archived = recorded_params(&requests, "thread/archive");
    assert_eq!(removed[0]["threadId"], original.to_string());
    assert_eq!(archived[0]["threadId"], removed[1]["threadId"]);
    // An agent can still be in the picker after its runtime has unloaded.
    app.agents_mut().upsert(
        unloaded, /*agent_nickname*/ None, /*agent_role*/ None, /*is_closed*/ false,
    );
    requests.lock().expect("request recorder lock").clear();
    app.handle_event(&mut tui, &mut server, change(original, "../trusted"))
        .await?;
    // Dispatch only queues /cd: configuration loading happens on a fresh loop iteration.
    assert_eq!(app.config.cwd, current.clone().abs());
    let pending = app
        .dispatcher.working_directory_change
        .take()
        .expect("valid /cd queued");
    Box::pin(app.finish_working_directory_change(&mut tui, &mut server, pending)).await;
    let forked = app.thread_ledger.current_mut().chat_widget.thread_id().expect("forked thread");
    assert_ne!(forked, original);
    let forked_rollout = app.thread_ledger.current_mut().chat_widget.rollout_path().expect("forked rollout");
    assert!(fs::read_to_string(&rollout)?.contains("saved history"));
    let copied = fs::read_to_string(&forked_rollout)?;
    let meta = codex_rollout::read_session_meta_line(&forked_rollout).await?;
    let base = meta.meta.history_base;
    assert!(copied.contains("saved history") || base.is_some_and(|h| h.thread_id == original));
    assert_eq!(app.config.cwd, trusted.clone().abs());
    let configured = app.root_session().await.expect("session");
    let source = codex_utils_path_uri::PathUri::from_abs_path(&agents.abs());
    assert!(configured.instruction_source_paths.contains(&source));
    assert_eq!(configured.approvals_reviewer, ApprovalsReviewer::AutoReview);
    let earlier_skills_requests = recorded_params(&requests, "skills/list");
    app.submit_active_thread_op(
        &mut server,
        AppCommand::list_skills(current.clone().abs().into(), /*force_reload*/ true),
    )
    .await?;
    assert_eq!(
        recorded_params(&requests, "skills/list"),
        earlier_skills_requests
    );
    let (cwd, result) = (current.clone().abs().into(), Err("stale skills".into()));
    let skills = AppEvent::SkillsListLoaded { cwd, result };
    let generation = app.thread_ledger.current_mut().chat_widget.plugin_account_generation;
    let plugin_refresh = uuid::Uuid::new_v4();
    app.thread_ledger.current_mut().chat_widget.pending_plugin_mentions_refresh = Some(plugin_refresh);
    let backend = server.backend_id();
    let plugin_mentions = |cwd, request_id| AppEvent::PluginMentionsLoaded {
        generation,
        backend,
        request_id,
        cwd,
        result: Ok(Some(Vec::new())),
    };
    let plugins = plugin_mentions(current.clone(), plugin_refresh);
    let superseded_plugins = plugin_mentions(trusted.clone(), uuid::Uuid::new_v4());
    let diff = AppEvent::DiffResult {
        thread_id: Some(original),
        cwd: current.clone().abs().into(),
        text: "stale diff".to_string(),
    };
    let branch = AppEvent::SyncThreadGitBranch {
        thread_id: original,
        branch: "stale".to_string(),
        cwd: current.clone(),
    };
    for event in [diff, skills, plugins, superseded_plugins, branch] {
        app.handle_event(&mut tui, &mut server, event).await?;
    }
    assert_eq!(
        app.thread_ledger.current_mut().chat_widget.pending_plugin_mentions_refresh,
        Some(plugin_refresh)
    );
    let current_plugins = plugin_mentions(trusted.clone(), plugin_refresh);
    app.handle_event(&mut tui, &mut server, current_plugins)
        .await?;
    assert_eq!(app.thread_ledger.current_mut().chat_widget.pending_plugin_mentions_refresh, None);
    let path = trusted.to_str().expect("trusted path");
    let output = history().join("").replace(path, "<PROJECT>");
    let message = &output[output.rfind('•').expect("change")..];
    assert_snapshot!(message, @"• Working directory changed to: <PROJECT>");
    assert!(!output.contains("stale skills"));
    assert!(app.overlay.is_none());
    assert_eq!(app.keymap.app.open_transcript, vec![plain(KeyCode::F(12))]);
    let anchor = app.runtime_working_directory_override.as_deref();
    assert_eq!(anchor, Some(trusted.as_path()));
    let effort = app.thread_ledger.current().chat_widget.current_reasoning_effort();
    assert_eq!(effort, Some(ReasoningEffortConfig::High));
    let approval = app.config.permissions.approval_policy.value();
    assert_eq!(approval, AskForApproval::OnRequest.to_core());
    let forks = recorded_params(&requests, "thread/fork");
    assert_eq!(forks.len(), 1);
    let params = &forks[0];
    assert_eq!(params["threadId"], serde_json::json!(original.to_string()));
    assert_eq!(params["cwd"], serde_json::json!(trusted));
    assert_eq!(params["approvalsReviewer"].as_str(), Some("auto_review"));
    assert_eq!(params["developerInstructions"], "destination policy");
    assert_eq!(params["deferGoalContinuation"], serde_json::json!(true));
    assert_eq!(&params["runtimeWorkspaceRoots"], &json!([trusted]));
    assert_eq!(rec(&requests, "hooks/list")[0]["cwds"], json!([trusted]));
    for suffix in "start resume settings/update archive".split(' ') {
        assert!(recorded_params(&requests, &format!("thread/{suffix}")).is_empty());
    }
    assert!(rec(req, "thread/metadata/update")[0]["threadId"] == params["threadId"]);
    let removed = recorded_params(&requests, "thread/unsubscribe");
    let expected = [original, child, unloaded];
    assert_eq!(removed.len(), expected.len());
    let found = |id: ThreadId| removed.iter().any(|p| p["threadId"] == id.to_string());
    assert!(expected.into_iter().all(found));
    let retained = server.thread_read(original, /*include_turns*/ false);
    assert_eq!(retained.await?.cwd, current.abs().canonicalize()?.into());
    assert_eq!(app.thread_ledger.current().chat_widget.config_ref().cwd, trusted.clone().abs());
    assert!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80).contains("SessionStart"));
    app.thread_ledger.current_mut().chat_widget
        .handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.harness_overrides.bypass_hook_trust = Some(true);
    requests.lock().expect("request recorder lock").clear();
    app.change_working_directory(&mut tui, &mut server, trusted.clone().abs())
        .await;
    assert!(app.config.bypass_hook_trust && !app.thread_ledger.current_mut().chat_widget.has_active_view());
    assert!(recorded_params(&requests, "hooks/list").is_empty());
    app.harness_overrides.bypass_hook_trust = None;
    app.harness_overrides.permission_profile = None;
    app.runtime_approval_policy_override = Some(RuntimeApprovalPolicyOverride::Restored(
        AskForApproval::OnRequest,
    ));
    app.runtime_permission_profile_override = Some(
        RuntimePermissionProfileOverride::from_restored_config(&app.config),
    );
    requests.lock().expect("request recorder lock").clear();
    app.change_working_directory(&mut tui, &mut server, untrusted.clone().abs())
        .await;
    assert_eq!(app.config.active_project.trust_level, Some(T::Untrusted));
    let approval = app.config.permissions.approval_policy.value();
    assert_eq!(approval, AskForApproval::UnlessTrusted.to_core());
    assert_eq!(rec(req, "thread/fork")[0]["approvalPolicy"], "untrusted");
    let warning = "Project-local config, hooks, and exec policies are disabled";
    assert!(history().iter().any(|line| line.contains(warning)));
    let untrusted_permissions = app
        .config
        .permissions
        .permission_profile()
        .to_legacy_sandbox_policy(&untrusted)?;
    assert_eq!(app.thread_ledger.current().chat_widget.config_panel_tui.mouse_scroll_speed, None);
    app.change_working_directory(&mut tui, &mut server, trusted.clone().abs())
        .await;
    assert_eq!(app.config.cwd.as_path(), trusted);
    assert_eq!(
        app.config.permissions.approval_policy.value(),
        AskForApproval::UnlessTrusted.to_core()
    );
    // The protected .codex directory follows the destination.
    let profile = app.config.permissions.permission_profile();
    assert_eq!(
        profile.to_legacy_sandbox_policy(&trusted)?,
        untrusted_permissions
    );
    assert!(
        !profile
            .file_system_sandbox_policy()
            .can_write_local_path_with_cwd(&trusted.join(".codex/config.toml"), &trusted)
    );
    app.thread_ledger.current_mut().chat_widget.open_config_panel();
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Char('/').into());
    app.thread_ledger.current_mut().chat_widget.handle_paste("mouse scroll speed".into());
    let panel = render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 120);
    assert!(
        panel
            .lines()
            .any(|line| { line.contains("Mouse scroll speed") && line.contains("1.75×") })
    );
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Enter.into());
    let handoff = std::iter::from_fn(|| events.try_recv().ok())
        .find_map(|event| match event {
            AppEvent::OpenConfigEditor(handoff) => Some(handoff),
            _ => None,
        })
        .expect("mouse scroll speed editor handoff");
    app.thread_ledger.current_mut().chat_widget.open_config_editor(
        handoff,
        crate::config_panel::ResumeCurrentAvailability::Available,
    );
    let picker = render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80);
    assert!(picker.contains("1.75× (current)"));

    // Moving up must keep the nested project's metadata protected, even if the
    // server can accept the move with a read-only profile.
    crate::legacy_core::config::set_project_trust_level(
        codex_home.path(),
        codex_home.path(),
        T::Trusted,
    )
    .map_err(|error| color_eyre::eyre::eyre!(error.to_string()))?;
    requests.lock().expect("request recorder lock").clear();
    app.change_working_directory(&mut tui, &mut server, codex_home.path().abs())
        .await;
    assert_eq!(rec(req, "thread/fork").len(), 1);
    let confirmed = app.thread_ledger.current_mut().chat_widget.confirmed_permissions.as_ref().unwrap();
    assert!(
        !confirmed
            .profile
            .file_system_sandbox_policy()
            .can_write_local_path_with_cwd(
                &trusted.join(".codex/config.toml"),
                &confirmed.cwd.to_path_buf()
            )
    );
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[test]
fn fresh_session_keeps_its_name_and_draft_when_cycling_backends() -> Result<()> {
    const TEST_STACK_SIZE_BYTES: usize = 8 * 1024 * 1024;

    std::thread::Builder::new()
        .name("tui-named-fresh-session".to_string())
        .stack_size(TEST_STACK_SIZE_BYTES)
        .spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(async {
                let mut app = make_test_app().await;
                let codex_home = tempdir()?;
                app.config.codex_home = codex_home.path().to_path_buf().abs();
                app.config.sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
                app.config.cli_auth_credentials_store_mode = codex_login::AuthCredentialsStoreMode::File;
                app.local_settings.user_config_path = codex_home.path().join("config.toml").abs();
                let local_project = tempdir()?;
                std::fs::create_dir(local_project.path().join(".git"))?;
                std::fs::write(local_project.path().join(".git/HEAD"), "ref: refs/heads/main\n")?;
                app.launch_cwd = local_project.path().to_path_buf();
                app.config.cwd = local_project.path().abs();
                app.backend_preference_context =
                    super::super::backend_selection::BackendPreferenceContext::new(&app.config, Some(app.launch_cwd.clone()));
                let write_user = |user: &str| {
                    app_test_support::write_chatgpt_auth(
                        codex_home.path(),
                        app_test_support::ChatGptAuthFixture::new("test-token")
                            .chatgpt_user_id(user)
                            .plan_type("plus"),
                        codex_login::AuthCredentialsStoreMode::File,
                    )
                    .expect("write preference user")
                };
                write_user("user-a");
                let project_key = codex_config::loader::project_trust_key(local_project.path());
                let mut expected_defaults = std::collections::BTreeMap::from([
                    (project_key.clone(), std::collections::BTreeMap::from([
                        ("chatgpt:user-b".to_string(), "local".to_string()),
                    ])),
                    ("other-project".to_string(), std::collections::BTreeMap::from([
                        ("chatgpt:user-a".to_string(), "remote.other".to_string()),
                    ])),
                ]);
                app.local_settings.tui.default_hosts = expected_defaults.clone();
                std::fs::write(
                    &app.local_settings.user_config_path,
                    toml::to_string(&serde_json::json!({
                        "projects": { (project_key.clone()): { "trust_level": "trusted" } },
                        "tui": { "default_hosts": expected_defaults },
                    }))?,
                )?;
                let (mut app_server, requests, proxy) = start_recording_app_server(
                    &app.config,
                    /*blocked_thread_list*/ None,
                    /*failed_thread_name*/ None,
                )
                .await?;
                let mut tui = crate::tui::test_support::make_test_tui()?;
                let init = app.chatwidget_init_for_forked_or_resumed_thread(
                    &mut tui, app.config.clone(), /*initial_user_message*/ None,
                );
                app.replace_chat_widget(ChatWidget::new_with_app_event(init));

                app.start_fresh_session(
                    &mut tui,
                    &mut app_server,
                    FreshSessionStart::PreserveCurrentView(None),
                    /*initial_user_message*/ None,
                    /*new_thread_name*/ Some("Add User".to_string()),
                )
                .await;

                let thread_id = app
                    .thread_ledger.current_mut().chat_widget
                    .thread_id()
                    .expect("fresh session should have a thread id");
                assert!(app.threads.overview.blank_sessions.contains_key(&thread_id));
                assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_name(), Some("Add User".to_string()));
                assert!(
                    requests
                        .lock()
                        .expect("request recorder lock")
                        .iter()
                        .any(|request| request.method == "thread/name/set"),
                    "fresh session should be named through the app server"
                );
                let thread = app_server
                    .thread_read(thread_id, /*include_turns*/ false)
                    .await?;
                assert_eq!(thread.name.as_deref(), Some("Add User"));
                // Deliver the metadata notification that populates Command Center.
                app.track_agents_overview_notification(&ServerNotification::ThreadStarted(
                    codex_app_server_protocol::ThreadStartedNotification { thread: thread.clone() },
                ));
                let retained_thread = ThreadId::new();
                let mut retained = thread.clone();
                retained.id = retained_thread.to_string();
                retained.name = Some("Other conversation".to_string());
                app.threads.overview.threads.insert(retained_thread, Some(retained));

                app.thread_ledger.current_mut().chat_widget.insert_str("unsent draft");
                app.agents_overview.pending_usage = Some((thread_id, uuid::Uuid::new_v4()));
                app.agents_overview.usage_disabled = true;
                let cwd = tempdir()?;
                let mut settings = app.backend_settings();
                settings.config.cwd = cwd.path().to_path_buf().abs();
                let other = crate::start_embedded_app_server_for_picker(&settings.config).await?;
                let destination = other.backend_id();
                let source = app_server.backend_id();
                app.bind_test_backend(app_server.backend_id());
                let mut backends = crate::app::backend_sessions::BackendSessions::from_initial(
                    app_server,
                    vec![other],
                );
                backends.settings.insert(destination, settings);
                backends.set_preference_key(source, "local");
                backends.set_preference_key(destination, "remote.work");
                assert_eq!(app.other_new_session_backend(&backends).await, None);
                app.handle_event(
                    &mut tui,
                    backends.session_at_mut(backends.registered_slot(app.selected_backend_id())),
                    AppEvent::ChooseNewSessionCheckout { name: None },
                ).await?;
                assert!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80).contains("Use current Git worktree"));
                app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
                assert_eq!(app.current_displayed_thread_id(), Some(thread_id));
                assert_eq!(recorded_params(&requests, "thread/start").len(), 1);
                let preference_path = app.local_settings.user_config_path.clone();
                let saved_defaults = || -> Result<std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>> {
                    let saved: toml::Value =
                        toml::from_str(&std::fs::read_to_string(&preference_path)?)?;
                    Ok(saved["tui"]["default_hosts"].clone().try_into()?)
                };
                assert!(app.backend_draft().is_some());
                let stale_request = uuid::Uuid::new_v4();
                app.agents_overview.active_refresh = Some((stale_request, source));
                app.start_new_session_on_other_backend(
                    &mut tui,
                    &mut backends,
                    destination,
                    crate::app::backend_selection::NewBackendSession::CarryDraft,
                )
                .await
                .expect("switch the named conversation with its draft");
                // The source's response may already be queued when the switch succeeds.
                app.apply_agents_overview_thread_refresh(
                    backends.session_at(backends.registered_slot(source)),
                    stale_request,
                    Ok(crate::app_event::AgentsOverviewThreadRefresh {
                        cleared_unread: Vec::new(),
                        threads: [(thread_id, Some((thread, false, None)))].into(),
                        last_messages: Default::default(),
                        recent_seed_complete: true,
                        discovery: None,
                        pinned_thread_ids: None,
                    }),
                );
                assert_eq!(app.selected_backend_id(), destination);
                expected_defaults.get_mut(&project_key).unwrap().insert(
                    "chatgpt:user-a".to_string(), "remote.work".to_string(),
                );
                assert_eq!(saved_defaults()?, expected_defaults);
                assert_eq!(app.local_settings.tui.default_hosts, expected_defaults);
                write_user("user-b");
                assert_eq!(app.other_new_session_backend(&backends).await, Some(source));
                write_user("user-a");
                assert_eq!(app.other_new_session_backend(&backends).await, None);

                assert_eq!(app.agents_overview.pending_usage, None);
                assert!(!app.agents_overview.usage_disabled);
                assert_eq!(app.config.cwd.as_path(), cwd.path());
                assert_eq!(app.thread_ledger.current_mut().chat_widget.thread_name().as_deref(), Some("Add User"));
                assert_eq!(app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(), "unsent draft");
                let destination_thread = app.thread_ledger.current_mut().chat_widget.thread_id().expect("destination thread");
                assert_ne!(destination_thread, thread_id);
                let view = app.agents_overview_view(
                    app.threads.overview.threads.values().flatten().cloned().collect(),
                    /*selected_thread_id*/ None,
                );
                assert_eq!(view.thread_ids(), vec![retained_thread]);
                insta::assert_debug_snapshot!(view.thread_ids().into_iter().map(|id| {
                    app.threads.overview.threads[&id].as_ref().unwrap().name.as_deref().unwrap()
                }).collect::<Vec<_>>(), @r#"
                [
                    "Other conversation",
                ]
                "#);
                assert!(!app.threads.overview.blank_sessions.contains_key(&thread_id));
                assert!(!app.thread_ledger.input_states.contains_key(&app.thread_view_key(thread_id)));
                assert!(!app.thread_ledger.channels.contains_key(&thread_id));
                assert_eq!(
                    recorded_params(&requests, "thread/unsubscribe"),
                    vec![serde_json::json!({"threadId": thread_id.to_string()})]
                );
                app.start_new_session_on_other_backend(
                    &mut tui,
                    &mut backends,
                    source,
                    crate::app::backend_selection::NewBackendSession::CarryDraft,
                )
                .await
                .expect("switch back with the draft");
                assert_eq!(app.selected_backend_id(), source);
                expected_defaults.get_mut(&project_key).unwrap().insert(
                    "chatgpt:user-a".to_string(), "local".to_string(),
                );
                assert_eq!(saved_defaults()?, expected_defaults);

                assert_eq!(app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(), "unsent draft");
                assert!(
                    !app.threads.overview.blank_sessions
                        .contains_key(&destination_thread)
                );
                assert!(
                    !app.thread_ledger.input_states
                        .contains_key(&app.thread_view_key(destination_thread))
                );
                assert!(!app.thread_ledger.channels.contains_key(&destination_thread));
                tui.pause_events();
                let blank = app.current_displayed_thread_id().expect("source draft");
                app.thread_ledger.current_mut().chat_widget.set_service_tier(Some("flex".into()));
                app.sync_active_thread_service_tier_to_cached_session().await;
                // An automatic fresh session may use another connection without changing
                // the user's last explicit choice.
                app.start_new_session_on_other_backend(
                    &mut tui,
                    &mut backends,
                    destination,
                    crate::app::backend_selection::NewBackendSession::Fresh { name: None },
                )
                .await
                .expect("start without an explicit default change");
                assert_eq!(
                    app.threads.overview.blank_sessions[&blank].session.service_tier.as_deref(),
                    Some("flex"),
                );
                assert_eq!(saved_defaults()?, expected_defaults);
                assert_eq!(app.local_settings.tui.default_hosts, expected_defaults);
                assert_eq!(app.new_thread_host_preference().await, Some("local"));
                backends.shutdown().await?;
                proxy.await??;
                Ok(())
            })
        })?
        .join()
        .expect("named fresh session test thread")
}


#[path = "new_session_tests.rs"]
mod new_session_tests;
#[path = "startup_defaults_tests.rs"]
mod startup_defaults_tests;

#[tokio::test]
async fn external_writer_escape_preserves_snapshot_and_explicit_quits() -> Result<()> {
    for target in [AppServerTarget::Embedded] {
        let (mut app, _codex_home) = make_history_test_app().await?;
        crate::app::test_support::use_modal_agents_overview(&mut app);
        let thread_id =
            create_history_rollout(&app.config, ThreadHistoryMode::Legacy, "owned elsewhere")?;
        let (mut server, requests, proxy) = start_recording_app_server(
            &app.config,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
        )
        .await?;
        app.app_server_target = target;
        app.bind_thread_view(Some(thread_id));
        app.bind_task_root(thread_id);
        app.ensure_thread_channel(thread_id).mark_external_writer();
        app.thread_ledger.current_mut().chat_widget.show_external_writer_thread();
        app.thread_ledger.current_mut().chat_widget.insert_str("Retained draft");
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        app.app_event_tx = AppEventSender::new(tx);
        let mut tui = crate::tui::test_support::make_test_tui()?;
        for key in [
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            app.handle_key_event(&mut tui, &mut server, key).await;
            assert_matches!(events.try_recv(), Ok(AppEvent::Exit(ExitMode::Immediate)));
        }
        app.handle_key_event(
            &mut tui,
            &mut server,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        )
        .await;
        assert!(app.thread_ledger.current_mut().chat_widget.has_active_view());
        loop {
            let event = tokio::time::timeout(Duration::from_secs(/*secs*/ 5), events.recv())
                .await?
                .expect("command center refresh");
            let refreshed = matches!(&event, AppEvent::AgentsOverviewThreadsLoaded { .. });
            Box::pin(app.handle_event(&mut tui, &mut server, event)).await?;
            if refreshed {
                break;
            }
        }
        assert_matches!(
            Box::pin(app.handle_event(
                &mut tui,
                &mut server,
                AppEvent::SelectAgentsOverviewThread { thread_id },
            ))
            .await?,
            AppRunControl::Continue
        );
        assert!(!app.thread_ledger.current_mut().chat_widget.has_active_view());
        assert_eq!(app.active_thread_id(), Some(thread_id));
        assert!(app.thread_ledger.current_mut().chat_widget.is_external_writer_view());
        assert_eq!(
            app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(),
            "Retained draft"
        );
        assert_eq!(
            app.thread_ledger.channels[&thread_id].attachment(),
            ThreadEventAttachment::ExternalWriter
        );
        assert!(requests.lock().unwrap().iter().all(|request| matches!(
            request.method.as_str(),
            "thread/read" | "thread/list" | "thread/loaded/list" | "thread/turns/list"
        )));
        server.shutdown().await?;
        proxy.await??;
    }
    Ok(())
}

#[tokio::test]
async fn command_center_read_only_open_requests_and_failure_preservation() -> Result<()> {
    for (history_capabilities, saved_turn_count) in [
        (HistoryCapabilities::Current, 0usize),
        (HistoryCapabilities::ReadAfterResumeFails, 0),
        (HistoryCapabilities::ItemsListFails, 6),
        (HistoryCapabilities::ItemsListFails, 101),
        (HistoryCapabilities::ItemsAndSummaryTurnsFail, 6),
    ] {
        let (mut app, _codex_home) = Box::pin(make_history_test_app()).await?;
        std::fs::write(
            app.config.codex_home.join("config.toml"),
            "[tui]\nresume_cwd = \"current\"\n",
        )?;
        for cwd in [test_path_buf("/"), app.config.cwd.to_path_buf()] {
            crate::legacy_core::config::set_project_trust_level(
                app.config.codex_home.as_path(),
                &cwd,
                codex_protocol::config_types::TrustLevel::Trusted,
            )
            .map_err(std::io::Error::other)?;
        }
        let history_mode = if matches!(
            history_capabilities,
            HistoryCapabilities::ItemsListFails | HistoryCapabilities::ItemsAndSummaryTurnsFail
        ) {
            ThreadHistoryMode::Paginated
        } else {
            ThreadHistoryMode::Legacy
        };
        let thread_id = create_history_rollout(&app.config, history_mode, "Locked task")?;
        if history_mode == ThreadHistoryMode::Paginated {
            let path = rollout_path(
                app.config.codex_home.as_path(),
                "2026-01-02T00-00-00",
                &thread_id.to_string(),
            );
            let mut contents = std::fs::read_to_string(&path)?;
            for index in 0..saved_turn_count {
                let first_ordinal = contents.lines().count();
                let events = [
                    EventMsg::TurnStarted(TurnStartedEvent {
                        turn_attribution: None,
                        turn_id: format!("saved-turn-{index}"),
                        client_turn_id: None,
                        root_turn_id: None,
                        trace_id: None,
                        started_at: None,
                        model_context_window: None,
                        collaboration_mode_kind: Default::default(),
                    }),
                    EventMsg::ItemCompleted(ItemCompletedEvent {
                        content_token_count: None,
                        thread_id,
                        turn_id: format!("saved-turn-{index}"),
                        item: TurnItem::UserMessage(UserMessageItem::new(&[CoreUserInput::Text {
                            text: "Locked task".to_string(),
                            text_elements: Vec::new(),
                        }])),
                        started_at_ms: None,
                        completed_at_ms: 0,
                    }),
                    EventMsg::ItemCompleted(ItemCompletedEvent {
                        content_token_count: None,
                        thread_id,
                        turn_id: format!("saved-turn-{index}"),
                        item: TurnItem::AgentMessage(AgentMessageItem {
                            file_environment: None,
                            moderation: None,
                            id: format!("saved-answer-{index}"),
                            content: vec![AgentMessageContent::Text {
                                text: "Saved final answer".to_string(),
                            }],
                            phase: Some(codex_protocol::models::MessagePhase::FinalAnswer),
                            memory_citation: None,
                            delivery: None,
                            questions: None,
                            content_format: None,
                            rendering: None,
                        }),
                        started_at_ms: None,
                        completed_at_ms: 0,
                    }),
                ];
                for (offset, event) in events.into_iter().enumerate() {
                    let record = serde_json::json!({
                        "timestamp": "2026-01-02T00:00:00Z",
                        "ordinal": first_ordinal + offset,
                        "type": "event_msg",
                        "payload": event,
                    });
                    contents.push_str(&format!("{record}\n"));
                }
            }
            std::fs::write(path, contents)?;
        }
        let mut owner = Box::pin(crate::start_embedded_app_server_for_picker(&app.config)).await?;
        Box::pin(owner.resume_thread(
            &app.local_settings,
            app.config.clone(),
            thread_id,
            crate::app_server_session::ResumeModelSettings::PreserveExistingThread,
        ))
        .await?;
        let (mut server, requests, proxy) = start_recording_app_server_with_history(
            &app.config,
            history_capabilities,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
            crate::app_server_session::ThreadParamsMode::Embedded,
            LoaderOverrides::default(),
        )
        .await?;
        app.app_server_target = AppServerTarget::Embedded;
        let current = Box::pin(server.start_thread(&app.config)).await?;
        let current_id = current.session.thread_id;
        app.enqueue_primary_thread_session(current.session, current.turns)
            .await?;
        let mut thread = owner
            .thread_read(thread_id, /*include_turns*/ false)
            .await?;
        // Keep the age label stable while the server exercises failure recovery.
        thread.updated_at = chrono::Utc::now().timestamp() - 7 * 24 * 60 * 60;
        let mut view = app.agents_overview_view(vec![thread], Some(thread_id));
        view.handle_paste("Keep this draft".into());
        app.thread_ledger.current_mut().chat_widget.show_bottom_pane_view(Box::new(view));
        let before = render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 96);
        requests.lock().unwrap().clear();
        let mut tui = crate::tui::test_support::make_test_tui()?;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        app.app_event_tx = AppEventSender::new(tx);

        app.runtime_approval_policy_override = Some(RuntimeApprovalPolicyOverride::Restored(
            AskForApproval::Never,
        ));
        app.runtime_permission_profile_override = Some(
            RuntimePermissionProfileOverride::from_restored_config(&app.config),
        );
        Box::pin(app.select_agents_overview_thread(&mut tui, &mut server, thread_id)).await?;
        assert_eq!(recorded_params(&requests, "thread/resume").len(), 1);
        assert!(recorded_params(&requests, "turn/start").is_empty());
        if matches!(
            history_capabilities,
            HistoryCapabilities::ReadAfterResumeFails
                | HistoryCapabilities::ItemsAndSummaryTurnsFail
        ) {
            let error = render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 96);
            insta::allow_duplicates! {
                insta::assert_snapshot!(error, @"
                  Unable to complete action
                  Couldn't load this conversation. Please try again.


                › 1. Return to command center

                  enter select · esc back
                ");
            }
            assert_eq!(app.current_displayed_thread_id(), Some(current_id));
            assert!(recorded_params(&requests, "thread/unsubscribe").is_empty());
            app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Esc.into());
            assert_eq!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 96), before);
        } else {
            assert_eq!(app.current_displayed_thread_id(), Some(thread_id));
            assert!(app.thread_ledger.current_mut().chat_widget.is_external_writer_view());
            assert_eq!(
                (
                    app.runtime_approval_policy_override,
                    app.runtime_permission_profile_override.as_ref()
                ),
                (None, None)
            );
            assert_eq!(
                app.thread_ledger.channels[&thread_id].attachment(),
                ThreadEventAttachment::ExternalWriter
            );
            let turns = app.thread_ledger.channels[&thread_id]
                .store
                .lock()
                .await
                .snapshot()
                .turns;
            assert!(serde_json::to_string(&turns)?.contains("Locked task"));
            if history_capabilities == HistoryCapabilities::ItemsListFails {
                let notice = std::iter::from_fn(|| events.try_recv().ok())
                    .filter_map(|event| match event {
                        AppEvent::InsertHistoryCell(cell) => {
                            Some(lines_to_single_string(&cell.display_lines(/*width*/ 200)))
                        }
                        _ => None,
                    })
                    .find(|message| message.contains("Showing up to 100 recent prompts"))
                    .expect("summary history notice");
                insta::allow_duplicates! {
                    insta::assert_snapshot!(notice, @"• Showing up to 100 recent prompts and final replies. Intermediate messages and tool activity are unavailable.");
                }
                assert!(serde_json::to_string(&turns)?.contains("Saved final answer"));
                assert!(!recorded_params(&requests, "thread/items/list").is_empty());
                assert_eq!(
                    turns.iter().map(|turn| turn.id.clone()).collect::<Vec<_>>(),
                    (saved_turn_count.saturating_sub(100)..saved_turn_count)
                        .map(|index| format!("saved-turn-{index}"))
                        .collect::<Vec<_>>()
                );
                assert_eq!(
                    recorded_params(&requests, "thread/turns/list")
                        .into_iter()
                        .filter(|params| params["itemsView"] == "summary")
                        .count(),
                    1
                );
                assert!(
                    recorded_params(&requests, "thread/read")
                        .iter()
                        .all(|params| !params["includeTurns"].as_bool().unwrap_or(false))
                );
                assert!(!server.has_older_history(thread_id));
            }
        }
        owner.shutdown().await?;
        server.shutdown().await?;
        proxy.await??;
    }
    Ok(())
}

#[path = "backend_ownership_tests.rs"]
mod backend_ownership_tests;

#[tokio::test]
async fn provider_error_preserves_partial_history_notice() -> Result<()> {
    for reopen_via_overview in [false, true] {
        let (mut app, _home) = Box::pin(make_history_test_app()).await?;
        std::fs::write(
            app.config.codex_home.join("config.toml"),
            "[tui]\nresume_cwd = 'current'\n",
        )?;
        for cwd in [test_path_buf("/"), app.config.cwd.to_path_buf()] {
            crate::legacy_core::config::set_project_trust_level(
                app.config.codex_home.as_path(),
                &cwd,
                codex_protocol::config_types::TrustLevel::Trusted,
            )
            .map_err(std::io::Error::other)?;
        }
        let mut saved_config = app.config.clone();
        saved_config.model_provider_id = "missing_provider".into();
        let thread_id = create_history_rollout(
            &saved_config,
            ThreadHistoryMode::Paginated,
            "Saved provider chat",
        )?;
        let (mut server, requests, proxy) = start_recording_app_server_with_history(
            &app.config,
            HistoryCapabilities::ItemsListFails,
            /*blocked_thread_list*/ None,
            /*failed_thread_name*/ None,
            crate::app_server_session::ThreadParamsMode::Embedded,
            LoaderOverrides::default(),
        )
        .await?;
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        app.app_event_tx = AppEventSender::new(sender);
        let mut tui = crate::tui::test_support::make_test_tui()?;
        if reopen_via_overview {
            Box::pin(app.select_agents_overview_thread(&mut tui, &mut server, thread_id)).await?;
        } else {
            let target = SessionTarget {
                backend_id: server.backend_id(),
                path: None,
                thread_id,
                cwd: None,
                history_mode: Some(ThreadHistoryMode::Paginated),
            };
            Box::pin(app.resume_target_session(&mut tui, &mut server, target)).await?;
        }
        assert!(app.thread_ledger.current_mut().chat_widget.has_provider_error());
        let notice = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                AppEvent::InsertHistoryCell(cell) => {
                    Some(lines_to_single_string(&cell.display_lines(/*width*/ 200)))
                }
                _ => None,
            })
            .find(|message| message.contains("Showing up to 100 recent prompts"))
            .expect("provider error should preserve the partial-history notice");
        insta::allow_duplicates! {
            insta::assert_snapshot!(notice, @"• Showing up to 100 recent prompts and final replies. Intermediate messages and tool activity are unavailable.");
        }
        assert!(
            recorded_params(&requests, "thread/turns/list")
                .iter()
                .any(|params| params["itemsView"] == "summary")
        );
        server.shutdown().await?;
        proxy.await??;
    }
    Ok(())
}

#[tokio::test]
async fn snapshot_thread_switch_discards_queued_previous_history() -> Result<()> {
    let (mut app, mut events, _op_rx) = make_test_app_with_channels().await;
    app.thread_ledger.current_mut().transcript_cells = vec![plain_line_cell("Previous thread transcript")];
    app.thread_ledger.current_mut().chat_widget
        .add_plain_history_lines(vec![Line::from("Previous queued history")]);
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let mut app_server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let next_thread_id = ThreadId::new();
    app.render_thread_snapshot(
        &mut tui,
        &mut app_server,
        next_thread_id,
        ThreadEventSnapshot {
            delegated_turns: Vec::new(),
            session: Some(test_thread_session(
                next_thread_id,
                test_path_buf("/tmp/next"),
            )),
            turns: vec![test_turn(
                "next-turn",
                TurnStatus::Completed,
                vec![ThreadItemPayload::UserMessage {
                    id: "next-user".to_string(),
                    client_id: None,
                    content: vec![AppServerUserInput::Text {
                        text: "Next thread prompt".to_string(),
                        text_elements: Vec::new(),
                    }],
                }],
            )],
            events: Vec::new(),
            active_reasoning_item: None,
            input_state: None,
        },
        /*resume_restored_queue*/ false,
    )
    .await?;
    assert_ne!(app.pending_thread_switch_resets, 0);
    while let Ok(event) = events.try_recv() {
        app.handle_event(&mut tui, &mut app_server, event).await?;
    }
    assert_eq!(app.pending_thread_switch_resets, 0);
    let rendered = app
        .render_transcript_lines_for_reflow(/*width*/ 80)
        .lines
        .iter()
        .map(rendered_line_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!rendered.contains("Previous thread transcript"));
    assert!(!rendered.contains("Previous queued history"));
    assert!(rendered.contains("Next thread prompt"));
    app_server.shutdown().await?;
    Ok(())
}
