use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn external_writer_view_quits_with_ctrl_c_or_q() -> Result<()> {
    let (mut app, mut events, _operations) = make_test_app_with_channels().await;
    app.thread_ledger.current_mut().chat_widget.show_external_writer_thread();
    let mut app_server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    while events.try_recv().is_ok() {}

    app.keymap.app.open_external_editor = vec![crate::key_hint::ctrl(KeyCode::Char('g'))];
    app.handle_key_event(
        &mut tui,
        &mut app_server,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    )
    .await;
    assert_eq!(
        app.thread_ledger.current_mut().chat_widget.external_editor_state(),
        ExternalEditorState::Closed
    );
    assert!(
        !events
            .try_recv()
            .is_ok_and(|event| matches!(event, AppEvent::LaunchExternalEditor))
    );

    for key in [
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
    ] {
        app.handle_key_event(&mut tui, &mut app_server, key).await;
        assert!(matches!(
            events.try_recv(),
            Ok(AppEvent::Exit(ExitMode::Immediate))
        ));
    }
    Ok(())
}

#[tokio::test]
async fn embedded_quit_confirms_stopping_a_running_side_conversation() -> Result<()> {
    let (mut app, mut events, mut ops) = make_test_app_with_channels().await;
    let (mut server, mut tui) = prepare_background_exit_test(&app, &mut events, &mut ops).await?;
    let id = ThreadId::new();
    app.thread_ledger
        .side_threads
        .insert(id, SideThreadState::new(ThreadId::new()));
    app.thread_ledger.channels.insert(
        id,
        ThreadEventChannel::new_with_session(
            THREAD_EVENT_CHANNEL_CAPACITY,
            test_thread_session(id, test_path_buf("/tmp/project")),
            vec![test_turn("side-turn", TurnStatus::InProgress, Vec::new())],
        ),
    );
    assert_matches!(
        app.handle_event(&mut tui, &mut server, AppEvent::Exit(ExitMode::Immediate))
            .await?,
        AppRunControl::Continue
    );
    insta::assert_snapshot!(
        "embedded_exit_running_sessions",
        render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 90)
    );
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Down.into());
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Enter.into());
    assert_matches!(
        app.handle_event(&mut tui, &mut server, events.try_recv()?)
            .await?,
        AppRunControl::Exit(ExitReason::UserRequested)
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn external_writer_view_preserves_draft_from_keys_and_paste() -> Result<()> {
    let (mut app, _events, _operations) = make_test_app_with_channels().await;
    let thread_id = ThreadId::new();
    app.enqueue_primary_thread_session(
        test_thread_session(thread_id, test_path_buf("/tmp/project")),
        Vec::new(),
    )
    .await?;
    app.ensure_thread_channel(thread_id).mark_external_writer();
    app.thread_ledger.current_mut().transcript_cells
        .push(Arc::new(history_cell::new_user_prompt(
            "Existing prompt".to_string(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )));
    app.thread_ledger.current_mut().chat_widget.insert_str("Retained draft");
    app.thread_ledger.current_mut().chat_widget.show_external_writer_thread();
    let mut app_server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;

    app.handle_tui_event(
        &mut tui,
        &mut app_server,
        TuiEvent::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
    )
    .await?;
    app.handle_tui_event(&mut tui, &mut app_server, TuiEvent::Paste("pasted".into()))
        .await?;
    assert_eq!(
        app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(),
        "Retained draft"
    );

    app.handle_tui_event(
        &mut tui,
        &mut app_server,
        TuiEvent::Key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL)),
    )
    .await?;
    assert!(app.overlay.is_some());
    app.handle_tui_event(
        &mut tui,
        &mut app_server,
        TuiEvent::Key(KeyCode::Esc.into()),
    )
    .await?;
    assert!(app.overlay.is_none());
    assert_eq!(
        (
            app.thread_ledger.current_mut().backtrack.primed,
            app.thread_ledger.current_mut().backtrack.overlay_preview_active,
            app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(),
        ),
        (false, false, "Retained draft".to_string()),
    );
    Ok(())
}

#[tokio::test]
async fn external_writer_view_opens_agents_with_left_and_vim_h() -> Result<()> {
    for key in [KeyCode::Left, KeyCode::Char('h')] {
        let (mut app, _, _) = make_test_app_with_channels().await;
        app.thread_ledger.current_mut().chat_widget.insert_str("Retained draft");
        if key == KeyCode::Char('h') {
            app.thread_ledger.current_mut().chat_widget.toggle_vim_mode_and_notify();
            // Fresh Vim widgets start in Insert, even when attachment disables the composer.
            app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Char('i').into());
        }
        app.thread_ledger.current_mut().chat_widget.show_external_writer_thread();
        let mut app_server = crate::start_embedded_app_server_for_picker(&app.config).await?;
        let mut tui = crate::tui::test_support::make_test_tui()?;
        tui.set_owned_screen(/*owned*/ true)?;

        app.handle_tui_event(&mut tui, &mut app_server, TuiEvent::Key(key.into()))
            .await?;

        assert!(app.agents_overview_has_focus());
        for kind in [KeyEventKind::Repeat, KeyEventKind::Press] {
            let held = KeyEvent::new_with_kind(key, KeyModifiers::NONE, kind);
            assert_eq!(
                app.thread_ledger.current_mut().chat_widget.consume_view_transition_key_event(held),
                key == KeyCode::Char('h')
            );
        }
        assert_eq!(
            app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(),
            "Retained draft"
        );
        tui.set_owned_screen(/*owned*/ false)?;
        app_server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn external_writer_view_respects_remapped_left() -> Result<()> {
    let config: omc_config::types::TuiKeymap = toml::from_str(
        "[global]\nopen_transcript = 'left'\n[editor]\nmove_left = 'ctrl-b'\n[list]\nmove_left = 'ctrl-h'\n[vim_normal]\nmove_left = ['q', 'r', 'f', 'h']\nfind_forward = []\nreplace_char = []\n",
    )?;
    let keymap = RuntimeKeymap::from_config(&config).map_err(|err| color_eyre::eyre::eyre!(err))?;
    for vim in [false, true] {
        let (mut app, _, _) = make_test_app_with_channels().await;
        app.thread_ledger.current_mut().chat_widget.apply_keymap_update(config.clone(), &keymap);
        app.keymap = keymap.clone();
        if vim {
            app.thread_ledger.current_mut().chat_widget.toggle_vim_mode_and_notify();
        }
        app.thread_ledger.current_mut().chat_widget.show_external_writer_thread();
        let mut app_server = crate::start_embedded_app_server_for_picker(&app.config).await?;
        let mut tui = crate::tui::test_support::make_test_tui()?;

        let allowed = |ch| {
            app.thread_ledger.current_mut().chat_widget
                .blocked_thread_command_center_key_pressed(KeyCode::Char(ch).into())
        };
        assert_eq!(
            ['q', 'r', 'f', 'h'].map(allowed),
            [false, false, false, vim]
        );
        if vim {
            insta::assert_snapshot!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 96));
        }
        app.handle_tui_event(
            &mut tui,
            &mut app_server,
            TuiEvent::Key(KeyCode::Left.into()),
        )
        .await?;
        assert!(app.thread_ledger.current_mut().chat_widget.no_modal_or_popup_active());
        assert!(app.overlay.is_some());
        app_server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn embedded_exit_keeps_the_session_summary() {
    let (mut app, _, _) = make_test_app_with_channels().await;
    let thread_id = prepare_embedded_thread(&mut app).unwrap();
    let mut exit_info = app.exit_info(ExitReason::UserRequested).await;
    exit_info.token_usage = TokenUsage {
        output_tokens: 2,
        total_tokens: 2,
        ..Default::default()
    };
    exit_info.resume_hint = Some(ResumableThread {
        thread_id,
        thread_name: None,
    });
    let output = exit_info
        .format_exit_messages(/*color_enabled*/ false)
        .join("\n")
        .replace(&thread_id.to_string(), "THREAD_ID");
    assert_snapshot!(output, @"
    Token usage: total=2 input=0 output=2
    To continue this session, run:
      codex resume THREAD_ID
    ");
}

fn prepare_embedded_thread(app: &mut App) -> Result<ThreadId> {
    let thread_id = ThreadId::new();
    app.bind_thread_view(Some(thread_id));
    app.thread_ledger.current_mut().chat_widget.handle_thread_session(test_thread_session(
        thread_id,
        test_path_buf("/tmp/project"),
    ));
    Ok(thread_id)
}

fn prepare_running_embedded_thread(app: &mut App) -> Result<ThreadId> {
    let thread_id = prepare_embedded_thread(app)?;
    app.thread_ledger.current_mut().chat_widget.handle_server_notification(
        turn_started_notification(thread_id, "turn-1"),
        /*replay_kind*/ None,
    );
    Ok(thread_id)
}

async fn open_running_task_exit_menu(
    app: &mut App,
    tui: &mut tui::Tui,
    app_server: &mut AppServerSession,
) {
    app.handle_key_event(
        tui,
        app_server,
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    )
    .await;
}

async fn prepare_background_exit_test(
    app: &App,
    app_event_rx: &mut mpsc::UnboundedReceiver<AppEvent>,
    op_rx: &mut mpsc::UnboundedReceiver<Op>,
) -> Result<(AppServerSession, tui::Tui)> {
    while app_event_rx.try_recv().is_ok() {}
    while op_rx.try_recv().is_ok() {}
    let app_server = crate::start_embedded_app_server_for_picker(&app.config).await?;
    Ok((app_server, crate::tui::test_support::make_test_tui()?))
}

#[tokio::test]
async fn non_daemon_ctrl_c_keeps_interrupt_behavior() -> Result<()> {
    let (mut app, mut app_event_rx, mut op_rx) = make_test_app_with_channels().await;
    prepare_running_embedded_thread(&mut app)?;
    let (mut app_server, mut tui) =
        prepare_background_exit_test(&app, &mut app_event_rx, &mut op_rx).await?;

    open_running_task_exit_menu(&mut app, &mut tui, &mut app_server).await;

    assert!(app.thread_ledger.current_mut().chat_widget.no_modal_or_popup_active());
    assert_matches!(op_rx.try_recv(), Ok(Op::Interrupt));
    assert!(app_event_rx.try_recv().is_err());
    Ok(())
}
