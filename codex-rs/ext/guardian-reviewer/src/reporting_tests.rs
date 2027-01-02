//! Review reporting with and without client events.

use super::*;
use omc_protocol::approvals::NetworkApprovalProtocol;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test_case::test_case(
    Some(GuardianAssessmentAction::NetworkAccess {
        target: "example.com".to_string(),
        host: "example.com".to_string(),
        protocol: NetworkApprovalProtocol::Https,
        port: 443,
    });
    "with client event"
)]
#[test_case::test_case(None; "without client event")]
fn review_completion_sets_event_timestamps_when_present(action: Option<GuardianAssessmentAction>) {
    let has_client_event = action.is_some();
    let mut report = ReviewReport::new(ReviewMetadata {
        turn_id: "turn".to_string(),
        review_id: "review".to_string(),
        target_item_id: None,
        plugin_id: None,
        script_path: None,
        action,
        review_reason: GuardianReviewReason::Policy,
        model_context: ModelInvocationContext {
            model_slug: "test-model".to_string(),
            reasoning_effort: None,
        },
    });
    if let Some(event) = &mut report.started {
        event.started_at_ms = 1_654_073_807_000;
    }
    assert_eq!(report.started_event().is_some(), has_client_event);
    let model: ModelInfo = serde_json::from_value(json!({
        "slug": "test-model",
        "display_name": "Test model",
        "supported_reasoning_levels": [],
        "shell_type": "disabled",
        "visibility": "none",
        "supported_in_api": false,
        "priority": 0,
        "support_verbosity": false,
        "truncation_policy": {"mode": "tokens", "limit": 1000},
        "experimental_supported_tools": []
    }))
    .expect("test model");

    let completed = report.complete(
        GuardianReviewOutcome::Error(crate::GuardianReviewError::Timeout),
        &model,
        /*require_guardian*/ true,
        /*completed_at_ms*/ 1_792_141_011_000,
    );
    assert_eq!(
        completed
            .event
            .as_ref()
            .map(|event| (event.started_at_ms, event.completed_at_ms)),
        has_client_event.then_some((1_654_073_807_000, Some(1_792_141_011_000)))
    );
}
