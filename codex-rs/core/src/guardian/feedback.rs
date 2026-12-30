//! No-op Guardian failed-review feedback hook retained after removing `codex-feedback`.

use super::GuardianReviewSession;
use crate::guardian::GuardianApprovalRequest;
use crate::guardian::GuardianReviewContext;
use crate::guardian::review_session::GuardianReviewSessionOutcome;
use crate::session::session::Session;
use codex_guardian_reviewer::ReviewFeedbackSettings;

impl GuardianReviewSession {
    pub(in crate::guardian) async fn record_failed_review(
        &self,
        _parent: &Session,
        _context: &GuardianReviewContext,
        _request: &GuardianApprovalRequest,
        _model: &str,
        _settings: ReviewFeedbackSettings,
        _outcome: &GuardianReviewSessionOutcome,
    ) {
    }
}
