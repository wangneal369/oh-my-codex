use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use base64::Engine as _;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use futures::SinkExt;
use futures::StreamExt;
use omc_core::TurnInputRequest;
use omc_features::Feature;
use omc_protocol::models::PermissionProfile;
use omc_protocol::protocol::AskForApproval;
use omc_protocol::protocol::EventMsg;
use omc_protocol::protocol::SandboxPolicy;
use omc_protocol::protocol::ThreadSettingsOverrides;
use omc_protocol::user_input::UserInput;
use serde_json::Value;
use serde_json::json;
use test_case::test_case;
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

const CALL_ID: &str = "sandbox-denied-call";

async fn send_json(ws: &mut WebSocketStream<TcpStream>, value: Value) {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .expect("send json-rpc message");
}

async fn recv_json(ws: &mut WebSocketStream<TcpStream>) -> Option<Value> {
    loop {
        let msg = ws.next().await?.ok()?;
        match msg {
            Message::Text(text) => return serde_json::from_str(text.as_ref()).ok(),
            Message::Binary(bytes) => return serde_json::from_slice(bytes.as_ref()).ok(),
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(_) => return None,
            _ => continue,
        }
    }
}

async fn serve_sandbox_denied_exec_server(
    listener: TcpListener,
    stderr_output: String,
    exit_code: i32,
) {
    let (stream, _) = listener.accept().await.expect("accept exec-server client");
    let mut ws = accept_async(stream).await.expect("websocket handshake");

    while let Some(request) = recv_json(&mut ws).await {
        match request["method"].as_str() {
            Some("initialize") => {
                send_json(
                    &mut ws,
                    json!({
                        "id": request["id"],
                        "result": { "sessionId": "sandbox-denial-test" }
                    }),
                )
                .await;
            }
            Some("initialized") => {}
            Some("environment/info") => {
                send_json(
                    &mut ws,
                    json!({
                        "id": request["id"],
                        "result": {
                            "shell": { "name": "zsh", "path": "/bin/zsh" },
                            "platformOs": "linux",
                            "capabilities": {}
                        }
                    }),
                )
                .await;
            }
            Some("process/start") => {
                let process_id = request["params"]["processId"]
                    .as_str()
                    .expect("process/start should include processId")
                    .to_string();
                send_json(
                    &mut ws,
                    json!({
                        "id": request["id"],
                        "result": { "processId": &process_id }
                    }),
                )
                .await;
                send_json(
                    &mut ws,
                    json!({
                        "method": "process/output",
                        "params": {
                            "processId": &process_id,
                            "seq": 1,
                            "stream": "stderr",
                            "chunk": base64::engine::general_purpose::STANDARD.encode(&stderr_output),
                        }
                    }),
                )
                .await;
                send_json(
                    &mut ws,
                    json!({
                        "method": "process/exited",
                        "params": {
                            "processId": &process_id,
                            "seq": 2,
                            "exitCode": exit_code,
                            "sandboxDenied": true,
                        }
                    }),
                )
                .await;
                send_json(
                    &mut ws,
                    json!({
                        "method": "process/closed",
                        "params": { "processId": &process_id, "seq": 3 }
                    }),
                )
                .await;
            }
            Some("process/read") => {
                send_json(
                    &mut ws,
                    json!({
                        "id": request["id"],
                        "result": {
                            "chunks": [],
                            "nextSeq": 4,
                            "exited": true,
                            "exitCode": exit_code,
                            "closed": true,
                            "failure": null,
                            "sandboxDenied": true,
                        }
                    }),
                )
                .await;
            }
            Some(_) if !request["id"].is_null() => {
                send_json(&mut ws, json!({ "id": request["id"], "result": {} })).await;
            }
            _ => {}
        }
    }
}

#[test_case(
    AskForApproval::Never,
    false,
    1,
    "private command output\nread-only file system",
    "reason: read_only_file_system",
    "escalation prompts are disabled by the current approval policy"
    ; "never_policy_exit_1"
)]
#[test_case(
    AskForApproval::Never,
    false,
    0,
    "private command output\nread-only file system",
    "reason: read_only_file_system",
    "escalation prompts are disabled by the current approval policy"
    ; "never_policy_closed_output_exit_0"
)]
#[test_case(
    AskForApproval::OnRequest,
    false,
    1,
    "cat: /protected/secret.txt: Permission denied",
    "reason: permission_denied, path: /protected/secret.txt",
    r#"sandbox_permissions="require_escalated""#
    ; "on_request_with_path"
)]
#[test_case(
    AskForApproval::OnRequest,
    true,
    1,
    r"C:\secret\file.txt: Access is denied.",
    r"reason: access_denied, path: C:\secret\file.txt",
    r#"sandbox_permissions="with_additional_permissions""#
    ; "on_request_with_additional_permissions_and_windows_path"
)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_command_surfaces_sandbox_denial_diagnostics_to_model(
    approval_policy: AskForApproval,
    exec_permission_approvals_enabled: bool,
    exit_code: i32,
    stderr_output: &str,
    expected_detail: &str,
    expected_recovery: &str,
) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let exec_server_url = format!("ws://{}", listener.local_addr()?);
    let exec_server = tokio::spawn(serve_sandbox_denied_exec_server(
        listener,
        stderr_output.to_string(),
        exit_code,
    ));

    let server = start_mock_server().await;
    let response_mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call(
                    CALL_ID,
                    "exec_command",
                    &json!({ "cmd": "echo probe", "yield_time_ms": 1_000 }).to_string(),
                ),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-2", "done"),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;

    let test = test_codex()
        .with_exec_server_url(exec_server_url)
        .with_config(move |config| {
            config.project_doc_max_bytes = 0;
            if exec_permission_approvals_enabled {
                config
                    .features
                    .enable(Feature::ExecPermissionApprovals)
                    .expect("enable exec permission approvals");
            } else {
                config
                    .features
                    .disable(Feature::ExecPermissionApprovals)
                    .expect("disable exec permission approvals");
            }
        })
        .build(&server)
        .await?;

    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "run a sandboxed probe".into(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                approval_policy: Some(approval_policy),
                sandbox_policy: Some(SandboxPolicy::DangerFullAccess),
                permission_profile: Some(PermissionProfile::Disabled),
                ..Default::default()
            }),
        )
        .await?;

    timeout(
        Duration::from_secs(10),
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnComplete(_))
        }),
    )
    .await
    .context("turn should complete")?;

    let requests = response_mock.requests();
    let follow_up = requests
        .get(1)
        .context("expected follow-up model request with tool output")?;
    let (output, _success) = follow_up
        .function_call_output_content_and_success(CALL_ID)
        .context("exec_command output should be model visible")?;
    let output = output.context("exec_command output should contain text")?;

    assert!(
        output.contains(stderr_output),
        "expected original output to be preserved: {output}"
    );
    assert!(
        output.contains(&format!("Process exited with code {exit_code}")),
        "expected exit code header: {output}"
    );
    assert!(
        !output.contains("Process running with session ID"),
        "denied command must not expose a live session ID: {output}"
    );
    assert!(
        output.contains(&format!("blocked by the sandbox ({expected_detail})")),
        "expected sandbox denial diagnostic detail: {output}"
    );
    assert!(
        output.contains(expected_recovery),
        "expected recovery guidance: {output}"
    );

    exec_server.abort();
    Ok(())
}
