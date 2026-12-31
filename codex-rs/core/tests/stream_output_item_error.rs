use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use omc_core::CodexThread;
use omc_core::TurnInputRequest;
use omc_model_provider_info::ModelProviderInfo;
use omc_model_provider_info::WireApi;
use omc_protocol::protocol::EventMsg;
use omc_protocol::user_input::UserInput;
use std::time::Duration;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_string_contains;
use wiremock::matchers::method;
use wiremock::matchers::path;

async fn next_matching_event<F>(
    codex: &CodexThread,
    server: &MockServer,
    label: &str,
    mut predicate: F,
) -> EventMsg
where
    F: FnMut(&EventMsg) -> bool,
{
    let mut seen = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(10), codex.next_event()).await {
            Ok(Ok(ev)) => {
                if predicate(&ev.msg) {
                    return ev.msg;
                }
                seen.push(format!("{:?}", ev.msg));
            }
            Ok(Err(err)) => panic!("{label}: stream ended unexpectedly ({err}); seen={seen:?}"),
            Err(_) => {
                let reqs = server
                    .received_requests()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| format!("{} {}", r.method, r.url))
                    .collect::<Vec<_>>();
                panic!("{label}: timeout waiting for event; seen={seen:?}; requests={reqs:?}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_output_item_done_surfaces_error_and_allows_next_turn() {
    skip_if_no_network!();

    let server = MockServer::start().await;

    let malformed_sse = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_raw(
            sse(vec![
                ev_response_created("resp_malformed"),
                serde_json::json!({
                    "type": "response.output_item.done",
                    "item": {
                        "type": "message",
                        "role": "assistant",
                        "content": "not-an-array"
                    }
                }),
                ev_completed("resp_malformed"),
            ]),
            "text/event-stream",
        );

    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(body_string_contains("malformed item"))
        .respond_with(malformed_sse)
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;

    let valid_sse = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_raw(
            sse(vec![
                ev_response_created("resp_valid"),
                ev_assistant_message("msg_ok", "recovered"),
                ev_completed("resp_valid"),
            ]),
            "text/event-stream",
        );

    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(body_string_contains("valid follow up"))
        .respond_with(valid_sse)
        .expect(1)
        .mount(&server)
        .await;

    let provider = ModelProviderInfo {
        name: "mock-openai".into(),
        base_url: Some(format!("{}/v1", server.uri())),
        model_catalog_url: None,
        usage_url: None,
        env_key: Some("PATH".into()),
        env_key_instructions: None,
        experimental_bearer_token: None,
        auth: None,
        gateway_oauth: None,
        aws: None,
        wire_api: WireApi::Responses,
        query_params: None,
        http_headers: None,
        env_http_headers: None,
        request_max_retries: Some(0),
        stream_max_retries: Some(0),
        stream_idle_timeout_ms: Some(2_000),
        websocket_connect_timeout_ms: None,
        requires_openai_auth: false,
        supports_websockets: false,
        supports_standalone_web_search: false,
        capabilities: None,
        project_id: None,
        location: None,
        credential_file: None,
        include_internal_metadata: false,
    };

    let TestCodex { codex, .. } = test_codex()
        .with_config(move |config| {
            config.base_instructions = Some("You are a helpful assistant".to_string());
            config.model_provider = provider;
        })
        .build(&server)
        .await
        .unwrap();

    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "malformed item".into(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();

    let EventMsg::Error(error) =
        next_matching_event(&codex, &server, "turn1 error", |ev| {
            matches!(ev, EventMsg::Error(_))
        })
        .await
    else {
        unreachable!("predicate guarantees an error event");
    };
    assert!(
        error.message.contains("response.output_item.done"),
        "expected event name in error message, got {:?}",
        error.message
    );
    assert!(
        error.message.contains("message"),
        "expected item type in error message, got {:?}",
        error.message
    );

    let EventMsg::TurnComplete(completed) =
        next_matching_event(&codex, &server, "turn1 complete", |ev| {
            matches!(ev, EventMsg::TurnComplete(_))
        })
        .await
    else {
        unreachable!("predicate guarantees a turn complete event");
    };
    assert_eq!(completed.error, Some(error));

    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "valid follow up".into(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();

    let EventMsg::TurnComplete(completed) =
        next_matching_event(&codex, &server, "turn2 complete", |ev| {
            matches!(ev, EventMsg::TurnComplete(_))
        })
        .await
    else {
        unreachable!("predicate guarantees a turn complete event");
    };
    assert_eq!(completed.error, None);
    assert_eq!(completed.last_agent_message.as_deref(), Some("recovered"));
}
