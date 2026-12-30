//! Regression coverage for conditional interruption and detached abort tracing.
#![cfg(test)]

use super::*;
use crate::session::tests::make_session_and_context_with_rx;
use crate::session::tests::make_thread_for_session;
use crate::state::TurnKind;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::SessionSource;
use pretty_assertions::assert_eq;
use std::time::Duration;
use tokio::sync::Notify;

#[tokio::test]
async fn interrupt_if_no_pending_input_handles_cancelled_submission() {
    let (session, turn_context, rx_event) = make_session_and_context_with_rx().await;
    session
        .spawn_held_turn(
            Arc::clone(&turn_context),
            TurnKind::Regular,
            Arc::new(Notify::new()),
        )
        .await;
    let cancellation_token = session
        .turn_coordinator
        .inspect_running(|running| running.cancellation_token.clone())
        .await
        .expect("active task");
    let (thread, rx_sub) = make_thread_for_session(
        Arc::clone(&session),
        &turn_context,
        rx_event,
        SessionSource::Cli,
    )
    .await;
    thread.submit(Op::Interrupt).await.expect("fill the queue");

    let interrupt = thread.interrupt_if_no_pending_input(&turn_context.sub_id);
    tokio::pin!(interrupt);
    assert!(futures::poll!(interrupt.as_mut()).is_pending());
    // The pending submission still owns its reply sender when cancellation wins.
    cancellation_token.cancel();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(/*secs*/ 1), interrupt)
            .await
            .expect("cancellation should unblock the submission")
            .expect("cancelling a submission does not mean the agent died"),
        false,
    );
    assert!(!rx_sub.is_closed());
    assert_eq!(rx_sub.len(), 1);
    session.abort_turn(TurnAbortReason::Interrupted).await;
}

#[tokio::test]
async fn interrupting_a_render_preserves_the_completed_source() {
    use crate::session::step_context::StepContext;
    use codex_extension_api::AgentMessageRenderer;
    use codex_protocol::items::AgentMessageFormat;
    use codex_protocol::items::AgentMessageItem;
    use codex_protocol::items::TurnItem;

    let (session, turn, rx) = make_session_and_context_with_rx().await;
    let mut step = StepContext::for_test(turn);
    let cancel = step.turn_cancellation.clone();
    Arc::make_mut(&mut step).renderer = Some(Arc::new(AgentMessageRenderer {
        format: AgentMessageFormat::IntelligentUi,
        render: Box::new(move |_| {
            let cancel = cancel.clone();
            Box::pin(async move {
                cancel.cancel();
                std::future::pending().await
            })
        }),
    }));
    let mut answer: AgentMessageItem = serde_json::from_value(serde_json::json!({
        "id": "answer", "content": [{"type": "Text", "text": "original"}]
    }))
    .unwrap();
    answer.content_format = step.message_renderer_format();
    tokio::time::timeout(
        Duration::from_secs(/*secs*/ 2),
        session.emit_turn_item_completed_with_metadata(
            &step.turn,
            TurnItem::AgentMessage(answer),
            /*content_token_count*/ None,
            /*user_input_extension_data*/ None,
            step.message_renderer(),
        ),
    )
    .await
    .expect("render should stop on interruption");
    assert!(step.turn_cancellation.is_cancelled());
    let EventMsg::ItemCompleted(completed) = rx.try_recv().expect("completed item").msg else {
        panic!("expected item completion");
    };
    let TurnItem::AgentMessage(answer) = completed.item else {
        panic!("missing answer")
    };
    assert_eq!(answer.source_text(), "original");
    assert_eq!(
        answer.content_format,
        Some(AgentMessageFormat::IntelligentUi)
    );
    assert!(answer.rendering.is_none());
}
