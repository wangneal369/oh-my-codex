//! Associates the selected verdict with its inference IDs and the turn's input losses.
//! A failed reconsideration retains the original denial. Cancellation still aborts.

use crate::GuardianReviewResponse;
use crate::GuardianReviewSessionOutcome;
use crate::ReviewTurnResult;
use crate::SessionDisposition;
use crate::outcome::ReviewInference;
use omc_guardian_context::TruncatedBytes;
use omc_protocol::protocol::GuardianAssessmentOutcome;
use std::sync::Mutex;
use std::sync::PoisonError;

struct ProvisionalDenial {
    response: GuardianReviewResponse,
}

#[derive(Default)]
struct Selection {
    truncated: Option<TruncatedBytes>,
    inference: Option<ReviewInference>,
    denial: Option<ProvisionalDenial>,
}

/// One review turn can span inspection calls and a second verdict. Keep the
/// inference identifiers with whichever response survives selection.
pub struct ReviewResponseSelection {
    reconsider_denials: bool,
    deny_threshold_basis_points: Option<u16>,
    selection: Mutex<Selection>,
}

impl ReviewResponseSelection {
    pub fn new(reconsider_denials: bool, deny_threshold_basis_points: Option<u16>) -> Self {
        Self {
            reconsider_denials,
            deny_threshold_basis_points,
            selection: Mutex::default(),
        }
    }

    pub fn reconsider_denials(&self) -> bool {
        self.reconsider_denials
    }

    /// Record the admitted review input once. Later inspection steps and reconsideration share it.
    pub fn record_truncation(&self, truncated: TruncatedBytes) {
        self.selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .truncated = Some(truncated);
    }

    /// Records this inference. Returns true if the caller should resample a
    /// terminal denial, retaining the original decision and its IDs for fallback.
    pub fn record_completion(
        &self,
        request_id: Option<&str>,
        response_id: &str,
        candidate: Option<String>,
    ) -> bool {
        let candidate =
            candidate.map(|raw| GuardianReviewResponse::new(raw, self.deny_threshold_basis_points));
        let mut selection = self
            .selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        selection.inference = Some(ReviewInference {
            request_id: request_id.map(str::to_owned),
            response_id: response_id.to_owned(),
        });
        if self.reconsider_denials
            && selection.denial.is_none()
            && let Some(mut response) = candidate
            && response
                .assessment()
                .is_ok_and(|assessment| assessment.outcome == GuardianAssessmentOutcome::Deny)
        {
            response.inference = selection.inference.take();
            selection.denial = Some(ProvisionalDenial { response });
            true
        } else {
            false
        }
    }

    /// Completes accounting and preserves the denial if the retry could not finish.
    pub fn finish(&self, mut result: ReviewTurnResult) -> ReviewTurnResult {
        let selection = std::mem::take(
            &mut *self
                .selection
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if let GuardianReviewSessionOutcome::Completed(Ok(Some(response))) = &mut result.outcome {
            response.inference = selection.inference;
        }
        if let Some(first) = selection.denial {
            first.resolve(&mut result);
        }
        if let GuardianReviewSessionOutcome::Completed(Ok(Some(response))) = &mut result.outcome {
            response.truncated = selection.truncated;
        }
        result
    }
}

impl ProvisionalDenial {
    fn resolve(mut self, result: &mut ReviewTurnResult) {
        let assessment = match &result.outcome {
            GuardianReviewSessionOutcome::Completed(Ok(Some(response))) => {
                response.assessment().ok()
            }
            GuardianReviewSessionOutcome::Completed(Ok(None) | Err(_))
            | GuardianReviewSessionOutcome::PromptBuildFailed(_)
            | GuardianReviewSessionOutcome::InputBudgetExceeded
            | GuardianReviewSessionOutcome::SessionFailed { .. }
            | GuardianReviewSessionOutcome::StaleAuthorization
            | GuardianReviewSessionOutcome::TimedOut
            | GuardianReviewSessionOutcome::Aborted => None,
        };
        if assessment.is_none() && !matches!(result.outcome, GuardianReviewSessionOutcome::Aborted)
        {
            self.response.recovered_denial = !result.turn_completed;
            result.outcome = GuardianReviewSessionOutcome::Completed(Ok(Some(self.response)));
            // Preserve the last committed reviewer context, without retaining a failed retry.
            if result.disposition == SessionDisposition::Reusable {
                result.disposition = SessionDisposition::Rollback;
            }
        }
    }
}
