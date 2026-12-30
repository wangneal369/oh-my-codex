//! Acquires host execution capacity without blocking the submission dispatcher.
//! Input stays on the turn context until admission succeeds, so abort owns cleanup.

use std::sync::Arc;

use codex_async_utils::OrCancelExt;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result;
use tokio_util::sync::CancellationToken;

use crate::agent::host::AgentTurnAdmission;
use crate::agent::host::AgentTurnAdmissionRequest;
use crate::session::TurnInput;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;

pub(super) async fn admit(
    session: &Arc<Session>,
    context: &Arc<TurnContext>,
    provider: &dyn AgentTurnAdmission,
    cancellation: &CancellationToken,
) -> Result<Vec<TurnInput>> {
    let guard = provider
        .admit_turn(AgentTurnAdmissionRequest {
            thread_id: session.thread_id,
            turn_id: context.sub_id.clone(),
        })
        .or_cancel(cancellation)
        .await
        .map_err(|_| CodexErr::new(CodexErrorDetails::TurnAborted))??;

    let input = session
        .turn_coordinator
        .grant_host_admission(context, cancellation, guard)
        .await?;
    Ok(input)
}

impl Session {
    pub(crate) fn host_turn_admission(&self) -> Option<&dyn AgentTurnAdmission> {
        match &self.agent_runtime {
            crate::agent::host::AgentRuntimeServices::Controller => None,
            crate::agent::host::AgentRuntimeServices::Host(services) => {
                Some(services.turn_admission.as_ref())
            }
        }
    }
}
