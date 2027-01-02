use anyhow::Result;
use core_test_support::responses;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_completed_with_tokens;
use core_test_support::responses::mount_response_sequence;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use omc_core::config::Config;
use omc_model_provider_info::ModelProviderInfo;
use omc_model_provider_info::built_in_model_providers;
use omc_protocol::protocol::EventMsg;
use omc_protocol::protocol::Op;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;
use wiremock::MockServer;
use wiremock::ResponseTemplate;

const FIRST_REPLY: &str = "FIRST_REPLY";
const FINAL_REPLY: &str = "FINAL_REPLY";

fn set_test_compact_prompt(config: &mut Config) {
    config.compact_prompt = Some("Summarize the conversation.".to_string());
}

fn openai_model_provider(server: &MockServer) -> ModelProviderInfo {
    let mut provider = built_in_model_providers(/*openai_base_url*/ None)["openai"].clone();
    provider.base_url = Some(format!("{}/v1", server.uri()));
    provider.supports_websockets = false;
    provider
}

async fn run_manual_compact_assert_no_errors(test: &core_test_support::test_codex::TestCodex) {
    test.codex.submit(Op::Compact).await.expect("submit compact");
    let mut errors = Vec::new();
    let mut compaction_started = 0usize;
    let mut compaction_completed = 0usize;
    wait_for_event(&test.codex, |event| match event {
        EventMsg::Error(err) => {
            errors.push(err.message.clone());
            false
        }
        EventMsg::ItemStarted(started)
            if matches!(
                started.item,
                omc_protocol::items::TurnItem::ContextCompaction(_)
            ) =>
        {
            compaction_started += 1;
            false
        }
        EventMsg::ItemCompleted(completed)
            if matches!(
                completed.item,
                omc_protocol::items::TurnItem::ContextCompaction(_)
            ) =>
        {
            compaction_completed += 1;
            false
        }
        EventMsg::TurnComplete(_) => true,
        _ => false,
    })
    .await;
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(
        compaction_started, 1,
        "expected exactly one ContextCompaction ItemStarted per compaction turn"
    );
    assert_eq!(
        compaction_completed, 1,
        "expected exactly one ContextCompaction ItemCompleted per compaction turn"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_provider_remote_compaction_unsupported_routes_directly_to_local_compaction()
-> Result<()> {
    let server = start_mock_server().await;
    let home = Arc::new(TempDir::new()?);
    fs::write(
        home.path().join("config.toml"),
        r#"
[model_providers.openai.capabilities]
remote_compaction = "unsupported"
"#,
    )?;
    let response_mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![ev_assistant_message("m1", FIRST_REPLY), ev_completed("r1")]),
            sse(vec![
                ev_assistant_message("s1", "LOCAL_OVERRIDE_SUMMARY"),
                ev_completed("r2"),
            ]),
        ],
    )
    .await;

    let test = test_codex()
        .with_home(home)
        .with_config(|config| {
            let base_url = config.model_provider.base_url.clone();
            config.model_provider = config.model_providers["openai"].clone();
            config.model_provider.base_url = base_url;
            config.model_provider.supports_websockets = false;
            set_test_compact_prompt(config);
        })
        .build(&server)
        .await?;

    test.submit_turn("hello before override compact").await?;
    run_manual_compact_assert_no_errors(&test).await;

    let requests = response_mock.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].inputs_of_type("compaction_trigger").is_empty(),
        "remote_compaction = \"unsupported\" must route directly to local compaction"
    );
    assert!(
        requests[1].has_content_kinds(&["compaction.prompt"]),
        "local compaction request should include compaction.prompt"
    );
    Ok(())
}

#[test_case::test_case(400; "http 400")]
#[test_case::test_case(404; "http 404")]
#[test_case::test_case(422; "http 422")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_compaction_v2_downgrades_to_local_and_caches_on_http_error(
    status: u16,
) -> Result<()> {
    let server = start_mock_server().await;
    let first_turn = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("m1", FIRST_REPLY),
            ev_completed("r1"),
        ]));
    let unsupported_remote = ResponseTemplate::new(status).set_body_json(json!({
        "detail": format!("compaction_trigger unsupported ({status})"),
    }));
    let local_compact_one = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("s1", "LOCAL_FALLBACK_SUMMARY_1"),
            ev_completed("r2"),
        ]));
    let local_compact_two = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("s2", "LOCAL_FALLBACK_SUMMARY_2"),
            ev_completed("r3"),
        ]));
    let response_mock = mount_response_sequence(
        &server,
        vec![
            first_turn,
            unsupported_remote,
            local_compact_one,
            local_compact_two,
        ],
    )
    .await;

    let provider = openai_model_provider(&server);
    let test = test_codex()
        .with_config(move |config| {
            config.model_provider = provider;
            set_test_compact_prompt(config);
        })
        .build(&server)
        .await?;

    test.submit_turn("hello before remote v2 failure").await?;
    run_manual_compact_assert_no_errors(&test).await;
    run_manual_compact_assert_no_errors(&test).await;

    let requests = response_mock.requests();
    assert_eq!(
        requests.len(),
        4,
        "expected turn + 1 failed remote + 2 local compactions"
    );
    assert_eq!(
        requests[1].inputs_of_type("compaction_trigger").len(),
        1,
        "first compaction attempts remote v2"
    );
    assert!(
        requests[2].inputs_of_type("compaction_trigger").is_empty()
            && requests[2].has_content_kinds(&["compaction.prompt"]),
        "failed remote v2 immediately falls back to local compaction"
    );
    assert!(
        requests[3].inputs_of_type("compaction_trigger").is_empty()
            && requests[3].has_content_kinds(&["compaction.prompt"]),
        "second compaction in same session bypasses remote v2 without sending compaction_trigger"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_compaction_v2_downgrades_to_local_and_caches_on_zero_compaction_items() -> Result<()>
{
    let server = start_mock_server().await;
    let response_mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![ev_assistant_message("m1", FIRST_REPLY), ev_completed("r1")]),
            sse(vec![
                ev_assistant_message("no-compact", "just text, no compaction item"),
                ev_completed("r-empty-compact"),
            ]),
            sse(vec![
                ev_assistant_message("s1", "LOCAL_FALLBACK_SUMMARY_1"),
                ev_completed("r2"),
            ]),
            sse(vec![
                ev_assistant_message("s2", "LOCAL_FALLBACK_SUMMARY_2"),
                ev_completed("r3"),
            ]),
        ],
    )
    .await;

    let provider = openai_model_provider(&server);
    let test = test_codex()
        .with_config(move |config| {
            config.model_provider = provider;
            set_test_compact_prompt(config);
        })
        .build(&server)
        .await?;

    test.submit_turn("hello before empty remote v2 response")
        .await?;
    run_manual_compact_assert_no_errors(&test).await;
    run_manual_compact_assert_no_errors(&test).await;

    let requests = response_mock.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[1].inputs_of_type("compaction_trigger").len(), 1);
    assert!(
        requests[2].inputs_of_type("compaction_trigger").is_empty()
            && requests[2].has_content_kinds(&["compaction.prompt"]),
        "zero compaction items immediately falls back to local compaction"
    );
    assert!(
        requests[3].inputs_of_type("compaction_trigger").is_empty()
            && requests[3].has_content_kinds(&["compaction.prompt"]),
        "second compaction in same session bypasses remote v2 without sending compaction_trigger"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_compaction_downgrades_to_local_and_caches_on_http_404() -> Result<()> {
    let server = start_mock_server().await;
    let first_turn = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("m1", FIRST_REPLY),
            ev_completed_with_tokens("r1", /*total_tokens*/ 500),
        ]));
    let not_found = ResponseTemplate::new(404).set_body_json(json!({
        "detail": "compaction endpoint not found",
    }));
    let local_auto = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("s1", "LOCAL_AUTO_SUMMARY"),
            ev_completed("r2"),
        ]));
    let second_turn = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("m2", FINAL_REPLY),
            ev_completed("r3"),
        ]));
    let manual_local = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("s2", "LOCAL_MANUAL_SUMMARY"),
            ev_completed("r4"),
        ]));
    let response_mock = mount_response_sequence(
        &server,
        vec![first_turn, not_found, local_auto, second_turn, manual_local],
    )
    .await;

    let provider = openai_model_provider(&server);
    let test = test_codex()
        .with_config(move |config| {
            config.model_provider = provider;
            config.model_auto_compact_token_limit = Some(200);
            set_test_compact_prompt(config);
        })
        .build(&server)
        .await?;

    test.submit_turn("first over-limit turn").await?;
    test.submit_turn("second turn triggers auto compact").await?;
    run_manual_compact_assert_no_errors(&test).await;

    let requests = response_mock.requests();
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[1].inputs_of_type("compaction_trigger").len(), 1);
    assert!(
        requests[2].inputs_of_type("compaction_trigger").is_empty()
            && requests[2].has_content_kinds(&["compaction.prompt"]),
        "auto-compaction falls back to local compaction on HTTP 404"
    );
    assert!(
        requests[4].inputs_of_type("compaction_trigger").is_empty()
            && requests[4].has_content_kinds(&["compaction.prompt"]),
        "manual compaction after auto-compaction downgrade skips remote v2"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_compaction_overflow_retry_preserves_initial_developer_context() -> Result<()> {
    let server = start_mock_server().await;
    let home = Arc::new(TempDir::new()?);
    fs::write(
        home.path().join("config.toml"),
        r#"
[model_providers.openai.capabilities]
remote_compaction = "unsupported"
"#,
    )?;
    let failed = responses::sse_failed("failed", "context_length_exceeded", "Context too long");
    let response_mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_assistant_message("m1", "OLD_ASSISTANT_REPLY"),
                ev_completed("r1"),
            ]),
            sse(vec![
                ev_assistant_message("m2", "RECENT_ASSISTANT_REPLY"),
                ev_completed("r2"),
            ]),
            failed.clone(),
            failed,
            sse(vec![
                ev_assistant_message("s1", "PRESERVED_CONTEXT_SUMMARY"),
                ev_completed("r3"),
            ]),
        ],
    )
    .await;

    let test = test_codex()
        .with_home(home)
        .with_config(|config| {
            let base_url = config.model_provider.base_url.clone();
            config.model_provider = config.model_providers["openai"].clone();
            config.model_provider.base_url = base_url;
            config.model_provider.supports_websockets = false;
            config.developer_instructions = Some("DEVELOPER_CONTEXT_CANARY".to_string());
            set_test_compact_prompt(config);
        })
        .build(&server)
        .await?;

    test.submit_turn("OLD_USER_TURN").await?;
    test.submit_turn("RECENT_USER_TURN").await?;
    run_manual_compact_assert_no_errors(&test).await;

    let requests = response_mock.requests();
    assert_eq!(requests.len(), 5);
    for (idx, request) in requests[2..].iter().enumerate() {
        assert!(
            request
                .message_input_texts("developer")
                .iter()
                .any(|text| text.contains("DEVELOPER_CONTEXT_CANARY")),
            "compact attempt {idx} lost initial developer context"
        );
        assert!(
            request
                .message_input_texts("user")
                .iter()
                .any(|text| text.contains("RECENT_USER_TURN")),
            "compact attempt {idx} lost recent user turn"
        );
    }
    assert!(
        requests[2]
            .message_input_texts("user")
            .iter()
            .any(|text| text.contains("OLD_USER_TURN"))
    );
    let evicted_old_user_after_retry = !requests[3]
        .message_input_texts("user")
        .iter()
        .any(|text| text.contains("OLD_USER_TURN"))
        || !requests[4]
            .message_input_texts("user")
            .iter()
            .any(|text| text.contains("OLD_USER_TURN"));
    assert!(
        evicted_old_user_after_retry,
        "overflow retry should evict oldest conversational turn while keeping developer context"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_compaction_v2_downgrades_to_local_and_caches_on_http_404_model_not_found()
-> Result<()> {
    let server = start_mock_server().await;
    let first_turn = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("m1", FIRST_REPLY),
            ev_completed("r1"),
        ]));
    let model_not_found = ResponseTemplate::new(404).set_body_json(json!({
        "error": {
            "type": "invalid_request_error",
            "code": "model_not_found",
            "message": "The model or compaction endpoint does not exist."
        }
    }));
    let local_compact_one = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("s1", "LOCAL_FALLBACK_SUMMARY_1"),
            ev_completed("r2"),
        ]));
    let local_compact_two = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(vec![
            ev_assistant_message("s2", "LOCAL_FALLBACK_SUMMARY_2"),
            ev_completed("r3"),
        ]));
    let response_mock = mount_response_sequence(
        &server,
        vec![
            first_turn,
            model_not_found,
            local_compact_one,
            local_compact_two,
        ],
    )
    .await;

    let provider = openai_model_provider(&server);
    let test = test_codex()
        .with_config(move |config| {
            config.model_provider = provider;
            set_test_compact_prompt(config);
        })
        .build(&server)
        .await?;

    test.submit_turn("hello before structured 404 model_not_found")
        .await?;
    run_manual_compact_assert_no_errors(&test).await;
    run_manual_compact_assert_no_errors(&test).await;

    let requests = response_mock.requests();
    assert_eq!(
        requests.len(),
        4,
        "expected turn + 1 failed remote + 2 local compactions"
    );
    assert_eq!(
        requests[1].inputs_of_type("compaction_trigger").len(),
        1,
        "first compaction attempts remote v2"
    );
    assert!(
        requests[2].inputs_of_type("compaction_trigger").is_empty()
            && requests[2].has_content_kinds(&["compaction.prompt"]),
        "structured 404 model_not_found immediately falls back to local compaction"
    );
    assert!(
        requests[3].inputs_of_type("compaction_trigger").is_empty()
            && requests[3].has_content_kinds(&["compaction.prompt"]),
        "second compaction in same session bypasses remote v2 without sending compaction_trigger"
    );
    Ok(())
}
