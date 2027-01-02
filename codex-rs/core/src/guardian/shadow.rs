//! Runs a best-effort GV3 verdict alongside each required fresh GV2 verdict.
//! Only preparation and inference are shared. No evidence, client events or feedback are published.

use crate::guardian::routes_approval_policy_to_guardian;
use crate::guardian::runtime::ReviewRuntime;
use crate::guardian_review::ShadowReviewer;
use omc_extension_api::ExtensionData;
use omc_features::Feature;
use omc_guardian_reviewer::GuardianReviewOutcome;
use omc_guardian_reviewer::GuardianReviewSessionOutcome;
use omc_guardian_reviewer::ReviewDeadline;
use omc_guardian_reviewer::ReviewHost;
use omc_guardian_reviewer::ReviewerTasks;
use omc_guardian_reviewer::run_before_review_deadline;
use omc_protocol::approvals::GuardianReviewReason;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;

#[derive(Default)]
struct ShadowTurn {
    aborted: CancellationToken,
}

impl ShadowReviewer {
    /// Cancel pending shadows and prevent later reviews from starting one for this turn.
    pub fn cancel_for_turn(turn_store: &ExtensionData) {
        turn_store.get_or_init(ShadowTurn::default).aborted.cancel();
    }
}

pub(in crate::guardian) fn start(
    live: &ReviewRuntime,
    approval_id: &str,
    reason: GuardianReviewReason,
) -> Option<DropGuard> {
    // A fresh review cannot be cut short by a late async approval.
    if reason != GuardianReviewReason::FreshRequired {
        return None;
    }
    let store = &live.session.services.thread_extension_data;
    let observer = store.get::<ShadowReviewer>()?;
    let turn = live.context.turn();
    let config = &turn.config;
    if live.attached_reviewer.is_some()
        || (observer.replay_actor_history && live.captured_actor_history.is_none())
        || !config.features.enabled(Feature::GuardianV3Shadow)
        || !config.features.enabled(Feature::GuardianV2)
        || !routes_approval_policy_to_guardian(
            live.context.approval_policy,
            live.context.approvals_reviewer,
        )
        // Even an unenforced budget can add reminders to the live agent's prompt.
        || live.session.work_budget().config().is_some()
        || live.validate_action().is_err()
    {
        return None;
    }
    let runtime = store.get::<ReviewerTasks>()?;
    let shadow_turn = turn.extension_data.get_or_init(ShadowTurn::default);
    // The live decision already holds a tracker token until this dispatch completes.
    if live.history_reset.is_cancelled()
        || runtime.cancellation.is_cancelled()
        || shadow_turn.aborted.is_cancelled()
        || observer.cancellation.is_cancelled()
    {
        return None;
    }
    let deadline = ReviewDeadline::from_timeout(config.guardian_review_timeout);
    let mut shadow = live.clone();
    if !observer.replay_actor_history {
        shadow.captured_actor_history = None;
    }
    shadow.attached_reviewer = Some(Arc::clone(&observer.reviewer));
    let review_id = approval_id.to_owned();
    let cancel = observer.cancellation.child_token();
    let pending = cancel.clone().drop_guard();
    let cancel_on_interrupt = cancel.clone().drop_guard();
    let review = async move {
        let prepared = run_before_review_deadline(deadline, Some(&cancel), async {
            let (request, context) = shadow.approval_inputs().await?;
            shadow
                .prepare_approval(&review_id, request, context, deadline, &cancel)
                .await
        })
        .await;
        if cancel.is_cancelled() {
            return;
        }
        let mut prepared = match prepared {
            Ok(Ok(result)) => result,
            Err(GuardianReviewSessionOutcome::TimedOut) => {
                tracing::debug!(%review_id, "Guardian shadow preparation timed out");
                return;
            }
            Err(_) => return, // Cancelled while waiting for preparation.
            Ok(Err(_)) => {
                tracing::debug!(%review_id, "Guardian shadow preparation failed");
                return;
            }
        };
        let Some(mut attached) = prepared.attached.take() else {
            return;
        };
        attached.config.spawn_config.feedback_enabled = false;
        // Drive a single attempt to completion, including cancellation and draining the session.
        // A retry could observe instructions that arrived after the live decision.
        if shadow.history_reset.is_cancelled() || cancel.is_cancelled() {
            return;
        }
        let outcome = attached
            .attempt(
                &shadow.session,
                &prepared,
                &shadow.reasons,
                shadow.captured_actor_history,
                deadline,
                &cancel,
            )
            .await;
        drop(attached);
        drop(prepared);
        // Retirement can surface as a transport error or arrive during usage recording
        // after the verdict was validated. Keep completed verdicts in the comparison.
        if cancel.is_cancelled() && matches!(&outcome, GuardianReviewOutcome::Error(_)) {
            tracing::debug!(%review_id, "Guardian shadow review cancelled");
            return;
        }
        match outcome {
            GuardianReviewOutcome::Completed(assessment) => {
                tracing::debug!(%review_id, outcome = ?assessment.outcome, "Guardian shadow verdict");
            }
            GuardianReviewOutcome::Error(error) => {
                tracing::debug!(%review_id, reason = ?error.failure_reason(), "Guardian shadow failure");
            }
            GuardianReviewOutcome::CachedApproval => {}
        }
    };
    let history_reset = live.history_reset.clone();
    runtime.tasks.spawn(async move {
        tokio::pin!(review);
        // These signals still apply after GV2 releases its pending-review guard.
        tokio::select! {
            biased;
            _ = shadow_turn.aborted.cancelled() => {}
            _ = history_reset.cancelled() => {}
            () = &mut review => return,
        }
        drop(cancel_on_interrupt);
        review.await; // Drain the cancelled attempt before releasing its reviewer.
    });
    Some(pending)
}
