//! Check the default board guidance in a real GV3 reviewer request.

use omc_guardian_reviewer::GuardianReviewSessionKind;
use omc_core::guardian_review::prepare_review_prewarm;
use omc_extension_api::SessionIsolation;
use omc_extension_api::ToolPolicy;
use omc_features::Feature;
use omc_protocol::config_types::ApprovalsReviewer;
use omc_protocol::openai_models::TruncationPolicyConfig;
use omc_protocol::protocol::EventMsg;
use omc_protocol::protocol::InternalSessionSource;
use omc_protocol::protocol::SessionSource;
use omc_protocol::turn_input::TurnInputRequest;
use omc_protocol::user_input::UserInput;
use core_test_support::responses::*;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blank_retrieval_instructions_use_default_board_guidance() -> anyhow::Result<()> {
    const V2_HISTORY_PROMPT: &str = "Use the V2 conversation history tools.";
    core_test_support::skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let test = test_codex()
        .with_model_info_override("test-gpt-5.1-codex", |model| {
            model.auto_review_model_override = Some(model.slug.clone());
            model.truncation_policy = TruncationPolicyConfig::bytes(/*limit*/ 64 * 1024);
        })
        .with_config(|config| {
            config.approvals_reviewer = ApprovalsReviewer::User;
            config.include_environment_context = false;
            config.features.enable(Feature::Apps).expect("enable apps");
            config
                .features
                .enable(Feature::GuardianConversationHistoryTools)
                .expect("enable Guardian history tools");
            config.guardian_conversation_history_prompt = Some(V2_HISTORY_PROMPT.into());
        })
        .build_with_auto_env(&server)
        .await?;
    let guidance = omc_guardian_v3::board_retrieval(Some(" "));
    let prepared = prepare_review_prewarm(&test.codex, guidance).await?;
    let (mut options, _state) = prepared
        .thread_options(GuardianReviewSessionKind::TrunkNew, /*snapshot*/ None)
        .await;
    options.session_source = Some(SessionSource::Internal(InternalSessionSource::Guardian));
    options
        .thread_extension_init
        .insert(SessionIsolation::Isolated);
    options.thread_extension_init.insert(ToolPolicy {
        allowed_tools: Some(Vec::new()),
        ..Default::default()
    });
    let spawned = test.thread_manager.start_thread(options).await?;
    let response = mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("review", "Evidence received."),
            ev_completed("review"),
        ]),
    )
    .await;
    spawned
        .thread
        .start_turn_if_idle(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Assess.".into(),
            text_elements: Vec::new(),
        }]))
        .await?;
    wait_for_event(&spawned.thread, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    let instructions = response.single_request().instructions_text();
    assert!(instructions.contains("list channels and subscribe"));
    assert!(!instructions.contains(V2_HISTORY_PROMPT));

    spawned.thread.shutdown_and_wait().await?;
    test.codex.shutdown_and_wait().await?;
    Ok(())
}
