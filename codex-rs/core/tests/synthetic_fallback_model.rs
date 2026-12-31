use anyhow::Result;
use core_test_support::responses;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use omc_core::TurnInputRequest;
use omc_models_manager::model_info::model_info_from_slug;
use omc_protocol::models::PermissionProfile;
use omc_protocol::openai_models::ApplyPatchToolType;
use omc_protocol::openai_models::ModelVisibility;
use omc_protocol::openai_models::ModelsResponse;
use omc_protocol::openai_models::TruncationPolicyConfig;
use omc_protocol::protocol::AskForApproval;
use omc_protocol::protocol::EventMsg;
use omc_protocol::protocol::ThreadSettingsOverrides;
use omc_protocol::user_input::UserInput;
use pretty_assertions::assert_eq;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn synthetic_fallback_model_honors_context_window_truncation_and_omits_apply_patch()
-> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let payload = format!("START-{}-END", "a".repeat(15_000));
    let call_id = "fallback-truncation-check";
    let read_cmd = if cfg!(windows) {
        "Get-Content -Raw payload.txt"
    } else {
        "cat payload.txt"
    };
    let tool_args = serde_json::json!({
        "cmd": read_cmd,
        "yield_time_ms": 10_000,
        "max_output_tokens": 20_000,
    });
    let mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                responses::ev_function_call(
                    call_id,
                    "exec_command",
                    &serde_json::to_string(&tool_args)?,
                ),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                responses::ev_assistant_message("msg-1", "done"),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;

    let slug = "unlisted-fallback-model";
    let test = test_codex()
        .with_model(slug)
        .with_config(|config| {
            config.model_catalog = None;
            config.model_context_window = Some(1_000_000);
            config.include_environment_context = false;
            config.include_permissions_instructions = false;
        })
        .build_with_auto_env(&server)
        .await?;
    std::fs::write(test.config.cwd.join("payload.txt"), &payload)?;

    let model_info = test
        .thread_manager
        .get_models_manager()
        .get_model_info(slug, &test.config.to_models_manager_config())
        .await;
    assert_eq!(model_info.context_window, Some(1_000_000));
    assert_eq!(model_info.max_context_window, None);
    assert_eq!(
        model_info.truncation_policy,
        TruncationPolicyConfig::tokens(/*limit*/ 10_000)
    );
    assert_eq!(model_info.apply_patch_tool_type, None);

    let mut override_cfg = test.config.to_models_manager_config();
    override_cfg.tool_output_token_limit = Some(321);
    let overridden = test
        .thread_manager
        .get_models_manager()
        .get_model_info(slug, &override_cfg)
        .await;
    assert_eq!(
        overridden.truncation_policy,
        TruncationPolicyConfig::tokens(/*limit*/ 321)
    );

    let (sandbox_policy, permission_profile) =
        turn_permission_fields(PermissionProfile::Disabled, test.config.cwd.as_path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "inspect fallback behavior".into(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                approval_policy: Some(AskForApproval::Never),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                ..Default::default()
            }),
        )
        .await?;
    let turn_started = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnStarted(_))
    })
    .await;
    let EventMsg::TurnStarted(started) = turn_started else {
        unreachable!("wait_for_event returned unexpected event");
    };
    assert_eq!(started.model_context_window, Some(950_000));
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    let requests = mock.requests();
    assert_eq!(requests.len(), 2);

    let first_instructions = requests[0].instructions_text();
    assert!(!first_instructions.contains("apply_patch"));
    assert!(!first_instructions.contains("applypatch"));
    assert!(!first_instructions.contains("apply-patch"));
    assert!(!first_instructions.contains("apply patches"));
    assert!(first_instructions.contains(
        "Edit files using the available shell or file-editing tools, keeping changes minimal and preserving existing formatting."
    ));

    let tools = requests[0].body_json()["tools"]
        .as_array()
        .expect("Responses tool catalog")
        .clone();
    assert!(!tools.iter().any(|tool| tool["name"] == "apply_patch"));

    let output_text = requests[1]
        .function_call_output_text(call_id)
        .expect("tool output");
    assert!(
        output_text.contains(&payload),
        "15k ASCII payload (~3.75k tokens) should not be truncated under default tokens(10_000) policy; got len={}",
        output_text.len()
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn synthetic_fallback_model_with_custom_catalog_apply_patch_keeps_guidance() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let mock = mount_sse_once(
        &server,
        sse(vec![ev_response_created("resp-1"), ev_completed("resp-1")]),
    )
    .await;

    let slug = "custom-fallback-with-patch";
    let mut model = model_info_from_slug(slug);
    model.visibility = ModelVisibility::List;
    model.apply_patch_tool_type = Some(ApplyPatchToolType::Freeform);
    let catalog = ModelsResponse {
        models: vec![model],
    };

    let test = test_codex()
        .with_model(slug)
        .with_config(move |config| {
            config.model_catalog = Some(catalog);
            config.include_environment_context = false;
            config.include_permissions_instructions = false;
        })
        .build_with_auto_env(&server)
        .await?;

    test.submit_turn("check apply_patch guidance").await?;

    let request = mock.single_request();
    let instructions = request.instructions_text();
    assert!(instructions.contains("Use the `apply_patch` tool to edit files"));

    let tools = request.body_json()["tools"]
        .as_array()
        .expect("Responses tool catalog")
        .clone();
    assert!(tools.iter().any(|tool| tool["name"] == "apply_patch"));

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catalog_model_context_window_override_still_clamps_to_max_context_window() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let _mock = mount_sse_once(
        &server,
        sse(vec![ev_response_created("resp-1"), ev_completed("resp-1")]),
    )
    .await;

    let slug = "catalog-capped-model";
    let mut model = model_info_from_slug(slug);
    model.visibility = ModelVisibility::List;
    model.context_window = Some(273_000);
    model.max_context_window = Some(400_000);
    model.effective_context_window_percent = 100;
    let catalog = ModelsResponse {
        models: vec![model],
    };

    let test = test_codex()
        .with_model(slug)
        .with_config(move |config| {
            config.model_catalog = Some(catalog);
            config.model_context_window = Some(1_000_000);
            config.include_environment_context = false;
            config.include_permissions_instructions = false;
        })
        .build_with_auto_env(&server)
        .await?;

    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "check catalog clamp".into(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let turn_started = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnStarted(_))
    })
    .await;
    let EventMsg::TurnStarted(started) = turn_started else {
        unreachable!("wait_for_event returned unexpected event");
    };
    assert_eq!(started.model_context_window, Some(400_000));
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    Ok(())
}
