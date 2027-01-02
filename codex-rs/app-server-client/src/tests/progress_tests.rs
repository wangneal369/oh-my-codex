#![cfg(test)]

//! Exercise the consumer queue with next_event paused, as when stdout is blocked.

use super::*;
use omc_app_server_protocol::McpToolCallProgressNotification;
use pretty_assertions::assert_eq;

fn progress(
    thread: &str,
    turn: &str,
    item: &str,
    message: &str,
) -> McpToolCallProgressNotification {
    McpToolCallProgressNotification {
        thread_id: thread.into(),
        turn_id: turn.into(),
        item_id: item.into(),
        message: message.into(),
    }
}

async fn next_progress(client: &mut AppServerClient) -> McpToolCallProgressNotification {
    if let Some(AppServerEvent::ServerNotification(notification)) = client.next_event().await
        && let ServerNotification::McpToolCallProgress(update) = *notification
    {
        return update;
    }
    panic!("expected MCP progress");
}

#[tokio::test]
async fn mcp_tool_call_progress_coalesces_while_next_event_is_paused() {
    let (command_tx, _) = mpsc::channel(1);
    let (tx, event_rx) = event_queue::channel(/*progress_capacity*/ 4);
    let mut client = AppServerClient {
        inner: ClientInner::Channel {
            command_tx,
            thread_permissions_reader: ThreadPermissionsReader::default(),
            event_rx,
            worker_handle: None,
        },
    };
    let send = |update| {
        tx.send(InProcessServerEvent::ServerNotification(Box::new(
            ServerNotification::McpToolCallProgress(update),
        )))
        .unwrap();
    };

    send(progress("a", "turn", "query", "Queued"));
    send(progress("b", "turn", "query", "Other thread"));
    send(progress("a", "other", "query", "Other turn"));
    send(progress("a", "turn", "scan", "Other item"));
    for n in 1..=1_000 {
        send(progress("a", "turn", "query", &format!("Page {n}")));
    }
    send(progress("a", "turn", "new", "At capacity"));
    let prompt = ServerRequest::ToolRequestUserInput {
        request_id: RequestId::Integer(1),
        params: ToolRequestUserInputParams {
            thread_id: "a".into(),
            turn_id: "turn".into(),
            item_id: "query".into(),
            questions: Vec::new(),
            is_blocking: true,
            auto_resolution_ms: None,
        },
    };
    tx.send(InProcessServerEvent::ServerRequest(Box::new(
        prompt.clone(),
    )))
    .unwrap();
    assert_eq!(
        next_progress(&mut client).await,
        progress("a", "turn", "query", "Page 1000")
    );
    send(progress("a", "turn", "new", "Resumed"));
    drop(tx);

    for expected in [
        progress("b", "turn", "query", "Other thread"),
        progress("a", "other", "query", "Other turn"),
        progress("a", "turn", "scan", "Other item"),
    ] {
        assert_eq!(next_progress(&mut client).await, expected);
    }
    let Some(AppServerEvent::ServerRequest(request)) = client.next_event().await else {
        panic!("expected the input prompt");
    };
    assert_eq!(*request, prompt);
    assert_eq!(
        next_progress(&mut client).await,
        progress("a", "turn", "new", "Resumed")
    );
    assert!(client.next_event().await.is_none());
}
