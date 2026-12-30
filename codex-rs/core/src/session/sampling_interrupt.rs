//! Cancels an opted-in child's tools while it retains its sampled item or installs its summary.

use super::session::Session;
use super::turn_context::TurnContext;
use super::turn_coordinator::InterruptOutcome;
use codex_protocol::error::Result as CodexResult;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Owned by the active turn through publication of its terminal event.
pub(crate) struct SamplingInterrupt {
    tools: CancellationToken,
    pub(super) finished: CancellationToken,
}

impl Drop for SamplingInterrupt {
    fn drop(&mut self) {
        self.finished.cancel();
    }
}

impl SamplingInterrupt {
    pub(super) fn new(tools: CancellationToken) -> Self {
        Self {
            tools,
            finished: CancellationToken::new(),
        }
    }

    pub(super) fn cancel_tools(&self) {
        self.tools.cancel();
    }

    pub(crate) fn enabled(turn: &TurnContext) -> bool {
        turn.multi_agent_version == codex_protocol::protocol::MultiAgentVersion::V3
            || turn.config.multi_agent_v2.interrupt_at_item_boundary
                && turn.multi_agent_version.uses_v2_runtime()
                && turn.parent_thread_id.is_some()
    }

    pub(crate) async fn register(
        session: &Session,
        turn: &TurnContext,
        tools: &CancellationToken,
    ) -> CodexResult<()> {
        session
            .turn_coordinator
            .register_sampling_interrupt(turn, tools)
            .await
    }

    /// Releases an uninterrupted attempt; returns whether a stop is pending instead.
    pub(crate) async fn unregister(session: &Session, turn: &TurnContext) -> bool {
        session
            .turn_coordinator
            .unregister_sampling_interrupt(turn)
            .await
    }

    pub(crate) fn is_requested(&self) -> bool {
        self.tools.is_cancelled()
    }

    pub(crate) async fn is_requested_for(session: &Session, turn: &TurnContext) -> bool {
        session
            .turn_coordinator
            .is_sampling_interrupt_requested(turn)
            .await
    }

    pub(super) async fn request(
        session: &Arc<Session>,
        slot_reply: Option<tokio::sync::oneshot::Sender<Arc<super::worker_stop::WorkerSlots>>>,
    ) {
        let outcome = session
            .turn_coordinator
            .request_interrupt(
                slot_reply,
                session.enabled(codex_features::Feature::WakeOnAgentMessages),
                || session.mark_interrupted(),
            )
            .await;
        match outcome {
            InterruptOutcome::AlreadyRequested => {}
            InterruptOutcome::HardAbort {
                had_active_turn,
                closing,
            } => {
                session
                    .finish_interrupt_abort(had_active_turn, closing)
                    .await;
            }
            InterruptOutcome::SamplingCancelled {
                interrupt_code_mode: true,
            } => {
                session
                    .services
                    .code_mode_service
                    .interrupt_active_cells()
                    .await;
            }
            InterruptOutcome::SamplingCancelled {
                interrupt_code_mode: false,
            } => {}
        }
    }
}
