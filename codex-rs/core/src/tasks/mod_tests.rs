use super::TASK_COMPACT_METRIC;
use super::emit_compact_metric;
use super::emit_turn_memory_metric;
use super::emit_turn_network_proxy_metric;
use crate::session::TurnInput;
use crate::session::session::Session;
use crate::session::tests::make_session_and_context_with_rx;
use crate::session::turn_context::TurnContext;
use crate::state::TurnKind;
use codex_otel::MetricsClient;
use codex_otel::MetricsConfig;
use codex_otel::SessionTelemetry;
use codex_otel::TURN_CRITICAL_PATH_CAPTURE_METRIC;
use codex_otel::TURN_CRITICAL_PATH_COMPONENT_METRIC;
use codex_otel::TURN_CRITICAL_PATH_DURATION_METRIC;
use codex_otel::TURN_MEMORY_METRIC;
use codex_otel::TURN_NETWORK_PROXY_METRIC;
use codex_otel::TURN_TOKEN_USAGE_METRIC;
use codex_otel::TURN_TOOL_CALL_METRIC;
use codex_otel::TURN_UNIFIED_EXEC_RUNNING_PROCESSES_METRIC;
use codex_protocol::ThreadId;
use codex_protocol::error::CodexErr;
use codex_protocol::models::AudioReference;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::TokenUsage;
use codex_protocol::user_input::UserInput;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::Notify;

impl Session {
    pub(crate) async fn spawn_cancellable_turn(self: &Arc<Self>, ctx: Arc<TurnContext>) {
        self.prepare_turn_replacement().await;
        self.start_cancellable_turn(ctx, Vec::new(), TurnKind::Regular)
            .await;
    }

    pub(crate) async fn start_cancellable_turn(
        self: &Arc<Self>,
        ctx: Arc<TurnContext>,
        input: Vec<TurnInput>,
        kind: TurnKind,
    ) {
        self.register_turn(
            ctx,
            input,
            /*reservation*/ None,
            kind,
            "session_task.never_ending",
            |token| {
                let cancellation = token.child_token();
                Some(Box::pin(async move {
                    cancellation.cancelled().await;
                    Ok(())
                }))
            },
        )
        .await;
    }

    pub(crate) async fn spawn_uncooperative_turn(
        self: &Arc<Self>,
        ctx: Arc<TurnContext>,
        input: Vec<TurnInput>,
    ) {
        self.prepare_turn_replacement().await;
        self.register_turn(
            ctx,
            input,
            /*reservation*/ None,
            TurnKind::Regular,
            "session_task.pending",
            |_| Some(Box::pin(std::future::pending())),
        )
        .await;
    }

    pub(crate) async fn spawn_completing_turn(
        self: &Arc<Self>,
        ctx: Arc<TurnContext>,
        input: Vec<TurnInput>,
    ) {
        self.prepare_turn_replacement().await;
        self.register_turn(
            ctx,
            input,
            /*reservation*/ None,
            TurnKind::Regular,
            "session_task.completing",
            |_| Some(Box::pin(async { Ok(()) })),
        )
        .await;
    }

    pub(crate) async fn spawn_held_turn(
        self: &Arc<Self>,
        ctx: Arc<TurnContext>,
        kind: TurnKind,
        finish: Arc<Notify>,
    ) {
        self.prepare_turn_replacement().await;
        self.start_command(
            ctx,
            kind,
            "session_task.step_activation_test",
            move |_, _, cancellation| async move {
                tokio::select! {
                    _ = cancellation.cancelled() => {},
                    _ = finish.notified() => {},
                }
                Ok(())
            },
        )
        .await;
    }
}

#[tokio::test]
async fn turn_completion_rejects_uploaded_audio_without_losing_other_pending_input() {
    let (session, turn_context, receiver) = make_session_and_context_with_rx().await;
    session
        .spawn_uncooperative_turn(Arc::clone(&turn_context), Vec::new())
        .await;
    while receiver.try_recv().is_ok() {}

    session
        .turn_coordinator
        .update_active_turn(|active| {
            let running = active
                .as_mut()
                .and_then(crate::state::ActiveTurn::running_mut)
                .expect("active pending task");
            running.pending_input.extend([TurnInput::UserInput {
            content: vec![
                UserInput::Text {
                    text: "preserve pending text".to_string(),
                    text_elements: Vec::new(),
                },
                UserInput::Audio {
                    audio: AudioReference::File {
                        file_id: "file_disabled_at_finish".to_string(),
                    },
                },
            ]
            .into_iter()
            .map(codex_user_input::ResolvedUserInput::from_client)
            .collect(),
            client_id: None,
            metadata: Default::default(),
        }]);
        })
        .await;

    let _ = session
        .try_finish_turn(
            Arc::clone(&turn_context),
            Ok(None),
            /*can_continue*/ false,
        )
        .await;

    let history = session.clone_history().await;
    assert!(history.raw_items().any(|item| {
        matches!(item, ResponseItem::Message { content, .. } if content.iter().any(|part| {
            matches!(part, ContentItem::InputText { text } if text == "preserve pending text")
        }))
    }));
    assert!(history.raw_items().all(|item| {
        !matches!(item, ResponseItem::Message { content, .. } if content.iter().any(|part| {
            matches!(part, ContentItem::InputAudio {
                audio: AudioReference::File { file_id, .. },
            } if file_id == "file_disabled_at_finish")
        }))
    }));

    let (saw_error, completed) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let mut saw_error = false;
        loop {
            match receiver.recv().await.expect("event channel open").msg {
                EventMsg::Error(error) => {
                    saw_error = true;
                    assert_eq!(error.codex_error_info, Some(CodexErrorInfo::BadRequest));
                }
                EventMsg::TurnComplete(completed) => break (saw_error, completed),
                _ => {}
            }
        }
    })
    .await
    .expect("task finish events");
    assert!(saw_error, "the rejected drain should emit an error event");
    assert_eq!(
        completed
            .error
            .as_ref()
            .and_then(|error| error.codex_error_info.clone()),
        Some(CodexErrorInfo::BadRequest)
    );
}
