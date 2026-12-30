//! Minimal types retained for Guardian feedback settings after removing `codex-feedback`.

use crate::GuardianReviewResponse;
use crate::GuardianReviewSessionOutcome;
use codex_protocol::ThreadId;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::GuardianAssessmentOutcome;

pub struct ReviewFeedbackContext<'a> {
    pub review_id: Option<&'a str>,
    pub reviewed_thread_id: ThreadId,
    pub reviewed_turn_id: &'a str,
    pub target_item_id: Option<&'a str>,
    pub reviewer_thread_id: ThreadId,
    pub model: &'a str,
    pub action: &'a str,
    pub action_truncated: bool,
    pub instructions: Option<&'a str>,
    pub history: Vec<&'a ResponseItem>,
}

pub struct ReviewFeedbackSettings {
    pub enabled: bool,
    pub ephemeral: bool,
}

pub struct FailedReviewFeedback<'a> {
    _status: &'static str,
    _response: Option<&'a GuardianReviewResponse>,
}

impl<'a> FailedReviewFeedback<'a> {
    pub fn for_outcome(
        outcome: &'a GuardianReviewSessionOutcome,
        settings: ReviewFeedbackSettings,
    ) -> Option<Self> {
        if !settings.enabled || settings.ephemeral {
            return None;
        }
        let (status, response) = match outcome {
            GuardianReviewSessionOutcome::Completed(Ok(Some(response))) => {
                match response.assessment() {
                    Ok(assessment) if assessment.outcome == GuardianAssessmentOutcome::Allow => {
                        return None;
                    }
                    Ok(_) => ("denied", Some(response)),
                    Err(_) => ("invalid_decision", Some(response)),
                }
            }
            GuardianReviewSessionOutcome::Completed(Ok(None)) => ("missing_decision", None),
            GuardianReviewSessionOutcome::Completed(Err(_))
            | GuardianReviewSessionOutcome::PromptBuildFailed(_)
            | GuardianReviewSessionOutcome::InputBudgetExceeded
            | GuardianReviewSessionOutcome::SessionFailed { .. } => ("failed", None),
            GuardianReviewSessionOutcome::TimedOut => ("timed_out", None),
            GuardianReviewSessionOutcome::Aborted => ("aborted", None),
            GuardianReviewSessionOutcome::StaleAuthorization => return None,
        };
        Some(Self {
            _status: status,
            _response: response,
        })
    }
}
