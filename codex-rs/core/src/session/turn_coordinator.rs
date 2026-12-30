//! Single owner of the active turn slot, reservation lifecycle, shutdown admission fence,
//! sampling-interrupt coordination, and V3 worker-slot snapshots.
//!
//! No production module outside this file locks the raw active-turn mutex directly.

use super::input_queue::InputQueue;
use super::input_queue::InputQueueActivity;
use super::input_queue::InputQueueEntry;
use super::input_queue::TurnInputQueue;
use super::prompts::Prompts;
use super::sampling_interrupt::SamplingInterrupt;
use super::turn_context::TurnContext;
use super::worker_stop::WorkerSlots;
use crate::codex_thread::TurnAdmissionState;
use crate::state::ActiveTurn;
use crate::state::FinishingTurn;
use crate::state::RunningTurn;
use crate::state::TurnAdmission;
use crate::state::TurnKind;
use crate::state::TurnState;
use codex_features::Feature;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::protocol::TurnAbortReason;
use codex_protocol::turn_input::NotSubmittedReason;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::PoisonError;
use tokio::sync::Mutex;
use tokio::sync::Semaphore;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;

/// Owns the turn-slot state machine and all locks that arbitrate turn admission,
/// steering, sampling interrupts, conditional stops, worker slots, and suspension.
pub(crate) struct TurnCoordinator {
    active_turn: Mutex<Option<ActiveTurn>>,
    /// Stop admitting work before shutdown takes the last task and warmup.
    shutting_down: CancellationToken,
    /// Keeps competing cross-lock publishers from repeatedly queuing behind each other.
    publication: Semaphore,
    /// Task registration and interruption snapshot these under `active_turn`.
    /// A task taken out of the active turn for abort can still hold its slot.
    worker_slots: StdMutex<WorkerSlots>,
}

/// RAII reservation of the `Preparing` active-turn slot.
///
/// Dropping a reservation before it is committed via [`TurnCoordinator::install_running`]
/// (or explicitly rolled back) clears the inactive slot automatically without touching
/// any running turn or newer reservation.
pub(crate) struct TurnReservation {
    coordinator: Arc<TurnCoordinator>,
    turn_state: Arc<Mutex<TurnState>>,
    armed: bool,
}

impl TurnReservation {
    fn new(coordinator: Arc<TurnCoordinator>, turn_state: Arc<Mutex<TurnState>>) -> Self {
        Self {
            coordinator,
            turn_state,
            armed: true,
        }
    }

    pub(crate) fn turn_state(&self) -> &Arc<Mutex<TurnState>> {
        &self.turn_state
    }

    pub(crate) fn commit(&mut self) {
        self.armed = false;
    }

    /// Deterministically clears the inactive reservation slot and awaits completion.
    pub(crate) async fn rollback(mut self) -> bool {
        self.armed = false;
        self.coordinator.clear_inactive_turn(&self.turn_state).await
    }
}

impl Drop for TurnReservation {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut guard) = self.coordinator.active_turn.try_lock() {
            clear_inactive_slot(&mut guard, &self.turn_state);
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let coordinator = Arc::clone(&self.coordinator);
            let turn_state = Arc::clone(&self.turn_state);
            handle.spawn(async move {
                coordinator.clear_inactive_turn(&turn_state).await;
            });
        }
    }
}

pub(crate) enum InterruptOutcome {
    AlreadyRequested,
    SamplingCancelled { interrupt_code_mode: bool },
    HardAbort {
        had_active_turn: bool,
        closing: Option<FinishingTurn>,
    },
}

pub(crate) enum BindTurnResult {
    Bound(Arc<Mutex<TurnState>>),
    ServerDraining,
    Superseded,
}

pub(crate) enum FinishTurnDecision {
    NoMatchingTurn,
    Continue,
    Finish(FinishingTurn),
}

pub(crate) enum SuspendDecision {
    NotActive,
    UnsupportedTask,
    Suspended(FinishingTurn),
}

fn clear_inactive_slot(
    slot: &mut Option<ActiveTurn>,
    turn_state: &Arc<Mutex<TurnState>>,
) -> bool {
    if let Some(active_turn) = slot.as_ref()
        && active_turn.running().is_none()
        && Arc::ptr_eq(&active_turn.turn_state, turn_state)
    {
        let removed = slot.take();
        drop(removed);
        true
    } else {
        false
    }
}

fn claim_abort_locked(
    active: &mut Option<ActiveTurn>,
    reason: &TurnAbortReason,
    wake_on_agent_messages: bool,
    on_mark_interrupted: impl FnOnce(),
) -> (bool, Option<FinishingTurn>) {
    let had_active_turn = active.is_some();
    if matches!(
        reason,
        TurnAbortReason::Interrupted | TurnAbortReason::BudgetLimited
    ) && active.as_ref().is_some_and(|turn| {
        turn.running().is_some() || (wake_on_agent_messages && !turn.is_finishing())
    }) {
        // A message can reserve work before the turn starts. Mark
        // it interrupted too, but leave a finishing turn's status intact
        // until its terminal event is persisted.
        on_mark_interrupted();
    }
    let closing = active.take().and_then(ActiveTurn::detach);
    (had_active_turn, closing)
}

impl TurnCoordinator {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            active_turn: Mutex::new(None),
            shutting_down: CancellationToken::new(),
            publication: Semaphore::new(/*permits*/ 1),
            worker_slots: StdMutex::new(WorkerSlots::default()),
        })
    }

    // ---- Shutdown admission fence ----

    pub(crate) fn is_admission_closed(&self) -> bool {
        self.shutting_down.is_cancelled()
    }

    pub(crate) fn close_admission(&self) {
        self.shutting_down.cancel();
    }

    // ---- Worker slots ----

    pub(crate) fn track_worker_slot(&self, enabled: bool) -> Option<DropGuard> {
        if !enabled {
            return None;
        }
        let mut slots = self
            .worker_slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Some(slots.track_new_slot())
    }

    pub(crate) fn worker_slots(&self) -> Arc<WorkerSlots> {
        let slots = self
            .worker_slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::new(slots.clone())
    }

    // ---- Read-only snapshots ----

    pub(crate) async fn has_turn(&self) -> bool {
        self.active_turn.lock().await.is_some()
    }

    pub(crate) async fn admission_state(&self) -> TurnAdmissionState {
        let active = self.active_turn.lock().await;
        match active.as_ref() {
            None => TurnAdmissionState::Idle,
            Some(turn) => turn.admission(),
        }
    }

    pub(crate) async fn inspect<R>(&self, f: impl FnOnce(Option<&ActiveTurn>) -> R) -> R {
        let active = self.active_turn.lock().await;
        f(active.as_ref())
    }

    pub(crate) fn try_inspect<R>(&self, f: impl FnOnce(Option<&ActiveTurn>) -> R) -> Option<R> {
        let active = self.active_turn.try_lock().ok()?;
        Some(f(active.as_ref()))
    }

    pub(crate) async fn inspect_running<R>(&self, f: impl FnOnce(&RunningTurn) -> R) -> Option<R> {
        let active = self.active_turn.lock().await;
        active.as_ref().and_then(ActiveTurn::running).map(f)
    }

    pub(crate) async fn inspect_running_for<R>(
        &self,
        expected: &TurnContext,
        f: impl FnOnce(&RunningTurn) -> R,
    ) -> Option<R> {
        let active = self.active_turn.lock().await;
        active
            .as_ref()
            .and_then(|turn| turn.running_for(expected))
            .map(f)
    }

    pub(crate) async fn turn_state_for(
        &self,
        context: &TurnContext,
    ) -> Option<Arc<Mutex<TurnState>>> {
        let active = self.active_turn.lock().await;
        let turn = active.as_ref()?;
        turn.running_for(context)?;
        Some(Arc::clone(&turn.turn_state))
    }

    pub(crate) async fn input_barrier(&self) -> Option<CancellationToken> {
        let active = self.active_turn.lock().await;
        active.as_ref().and_then(ActiveTurn::input_barrier)
    }

    pub(crate) async fn mutate<R>(&self, f: impl FnOnce(&mut Option<ActiveTurn>) -> R) -> R {
        let mut active = self.active_turn.lock().await;
        f(&mut active)
    }

    /// Run `f` atomically against the turn slot and `other` without holding the
    /// turn-slot lock while waiting for `other`, so steering and teardown proceed
    /// unblocked when `other` is contended.
    pub(crate) async fn with_turn_and<T, R>(
        &self,
        other: &Mutex<T>,
        f: impl FnOnce(&mut Option<ActiveTurn>, &mut T) -> R,
    ) -> R {
        let _permit = self
            .publication
            .acquire()
            .await
            .unwrap_or_else(|_| unreachable!("turn publication remains open"));
        loop {
            {
                let mut active = self.active_turn.lock().await;
                if let Ok(mut guard) = other.try_lock() {
                    return f(&mut active, &mut guard);
                }
            }
            drop(other.lock().await);
        }
    }

    /// Async-safe variant for coordinated turn-slot + `other` reads that do not
    /// mutate or need to check cancellation while acquiring.
    pub(crate) async fn with_turn_and_or_cancel<T, R>(
        &self,
        other: &Mutex<T>,
        cancellation: &CancellationToken,
        f: impl FnOnce(&mut Option<ActiveTurn>, &mut T) -> R,
    ) -> CodexResult<R> {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(CodexErr::TurnAborted),
            value = self.with_turn_and(other, f) => Ok(value),
        }
    }

    /// Runs an async closure while holding the active-turn lock.
    ///
    /// Reserved for operations that must keep turn-slot exclusion across an inner
    /// `TurnState` lock or persistence step (`register_turn`, `request_exec_approval`, etc.).
    pub(crate) async fn with_locked_async<R>(
        &self,
        f: impl AsyncFnOnce(&mut Option<ActiveTurn>) -> R,
    ) -> R {
        let mut active = self.active_turn.lock().await;
        f(&mut active).await
    }

    pub(crate) async fn with_locked_read_async<R>(
        &self,
        f: impl AsyncFnOnce(Option<&ActiveTurn>) -> R,
    ) -> R {
        let active = self.active_turn.lock().await;
        f(active.as_ref()).await
    }

    // ---- Reservations & lifecycle transitions ----

    pub(crate) async fn try_reserve_if(
        self: &Arc<Self>,
        from_recorded_mail: bool,
        check: impl AsyncFnOnce(Option<&ActiveTurn>) -> CodexResult<Result<(), NotSubmittedReason>>,
    ) -> CodexResult<Result<TurnReservation, NotSubmittedReason>> {
        let mut active = self.active_turn.lock().await;
        if let Err(reason) = check(active.as_ref()).await? {
            return Ok(Err(reason));
        }
        if self.is_admission_closed() {
            return Ok(Err(NotSubmittedReason::ServerDraining));
        }
        if active.is_some() {
            return Ok(Err(NotSubmittedReason::NotIdle));
        }
        let turn = active.insert(ActiveTurn::default());
        turn.from_recorded_mail = from_recorded_mail;
        Ok(Ok(TurnReservation::new(
            Arc::clone(self),
            Arc::clone(&turn.turn_state),
        )))
    }

    pub(crate) fn wrap_reservation(
        self: &Arc<Self>,
        turn_state: Arc<Mutex<TurnState>>,
    ) -> TurnReservation {
        TurnReservation::new(Arc::clone(self), turn_state)
    }

    pub(crate) async fn clear_inactive_turn(&self, turn_state: &Arc<Mutex<TurnState>>) -> bool {
        let mut active = self.active_turn.lock().await;
        clear_inactive_slot(&mut active, turn_state)
    }

    pub(crate) async fn try_bind_turn(
        &self,
        turn_id: &str,
        reservation: Option<&Arc<Mutex<TurnState>>>,
    ) -> BindTurnResult {
        let mut active = self.active_turn.lock().await;
        if self.is_admission_closed() {
            return BindTurnResult::ServerDraining;
        }
        let superseded = reservation.is_some_and(|state| {
            active
                .as_ref()
                .is_none_or(|turn| !Arc::ptr_eq(&turn.turn_state, state))
        });
        if superseded {
            return BindTurnResult::Superseded;
        }
        let turn = active.get_or_insert_with(ActiveTurn::default);
        if !turn.try_bind(turn_id) {
            return BindTurnResult::Superseded;
        }
        BindTurnResult::Bound(Arc::clone(&turn.turn_state))
    }

    pub(crate) async fn grant_host_admission(
        &self,
        context: &Arc<TurnContext>,
        cancellation: &CancellationToken,
        guard: crate::agent::types::AgentExecutionGuard,
    ) -> CodexResult<Vec<super::TurnInput>> {
        let mut active = self.active_turn.lock().await;
        let running = active
            .as_mut()
            .and_then(ActiveTurn::running_mut)
            .filter(|running| Arc::ptr_eq(&running.turn_context, context))
            .filter(|_| !cancellation.is_cancelled())
            .ok_or_else(|| CodexErr::new(CodexErrorDetails::TurnAborted))?;
        let input = context.take_initial_input().ok_or_else(|| {
            CodexErr::Fatal("initial input missing from the task awaiting host admission".into())
        })?;
        running.admission = TurnAdmission::Granted {
            _guard: Some(guard),
        };
        Ok(input)
    }

    // ---- Sampling interrupt & abort ----

    pub(crate) async fn register_sampling_interrupt(
        &self,
        turn: &TurnContext,
        tools: &CancellationToken,
    ) -> CodexResult<()> {
        let mut active = self.active_turn.lock().await;
        let active = active
            .as_mut()
            .filter(|active| active.running_for(turn).is_some())
            .ok_or(CodexErr::TurnAborted)?;
        if tools.is_cancelled() {
            return Err(CodexErr::TurnAborted);
        }
        active.sampling_interrupt = Some(SamplingInterrupt::new(tools.clone()));
        Ok(())
    }

    pub(crate) async fn unregister_sampling_interrupt(&self, turn: &TurnContext) -> bool {
        let mut active = self.active_turn.lock().await;
        let Some(active) = active
            .as_mut()
            .filter(|active| active.running_for(turn).is_some())
        else {
            return false;
        };
        if active
            .sampling_interrupt
            .as_ref()
            .is_some_and(SamplingInterrupt::is_requested)
        {
            return true;
        }
        active.sampling_interrupt = None;
        false
    }

    pub(crate) async fn is_sampling_interrupt_requested(&self, turn: &TurnContext) -> bool {
        let active = self.active_turn.lock().await;
        active
            .as_ref()
            .filter(|active| active.running_for(turn).is_some())
            .and_then(|active| active.sampling_interrupt.as_ref())
            .is_some_and(SamplingInterrupt::is_requested)
    }

    pub(crate) async fn request_interrupt(
        &self,
        slot_reply: Option<oneshot::Sender<Arc<WorkerSlots>>>,
        wake_on_agent_messages: bool,
        on_mark_interrupted: impl FnOnce(),
    ) -> InterruptOutcome {
        let mut active = self.active_turn.lock().await;
        if let Some(reply) = slot_reply {
            let _ = reply.send(self.worker_slots());
        }
        if let Some(turn) = active.as_ref()
            && let Some(interrupt) = turn.sampling_interrupt.as_ref()
        {
            if interrupt.is_requested() {
                return InterruptOutcome::AlreadyRequested;
            }
            interrupt.cancel_tools();
            let Some(running) = turn.running() else {
                return InterruptOutcome::AlreadyRequested;
            };
            running.mcp_elicitation_cancellation.cancel();
            InterruptOutcome::SamplingCancelled {
                interrupt_code_mode: running
                    .turn_context
                    .config
                    .features
                    .enabled(Feature::CodeModeInterrupt),
            }
        } else {
            let (had_active_turn, closing) = claim_abort_locked(
                &mut active,
                &TurnAbortReason::Interrupted,
                wake_on_agent_messages,
                on_mark_interrupted,
            );
            InterruptOutcome::HardAbort {
                had_active_turn,
                closing,
            }
        }
    }

    pub(crate) async fn claim_abort(
        &self,
        reason: &TurnAbortReason,
        wake_on_agent_messages: bool,
        on_mark_interrupted: impl FnOnce(),
    ) -> (bool, Option<FinishingTurn>) {
        let mut active = self.active_turn.lock().await;
        claim_abort_locked(&mut active, reason, wake_on_agent_messages, on_mark_interrupted)
    }

    pub(crate) async fn claim_targeted_abort(
        &self,
        expected: &TurnContext,
        reason: &TurnAbortReason,
        wake_on_agent_messages: bool,
        on_mark_interrupted: impl FnOnce(),
    ) -> Option<FinishingTurn> {
        let mut active = self.active_turn.lock().await;
        if active
            .as_ref()
            .is_some_and(|turn| turn.running_for(expected).is_some())
        {
            claim_abort_locked(&mut active, reason, wake_on_agent_messages, on_mark_interrupted).1
        } else {
            None
        }
    }

    pub(crate) async fn try_conditional_stop(
        &self,
        turn_id: &str,
        has_pending_mailbox_items: impl FnOnce() -> bool,
        reply_is_closed: bool,
        on_mark_interrupted: impl FnOnce(),
    ) -> Option<FinishingTurn> {
        let mut active = self.active_turn.lock().await;
        let turn = active.as_mut()?;
        let eligible = turn.running().is_some_and(|running| {
            running.turn_context.sub_id == turn_id && running.pending_input.is_empty()
        });
        if !eligible || has_pending_mailbox_items() || reply_is_closed {
            return None;
        }
        on_mark_interrupted();
        // Keep the slot occupied so injected mail can wake only after TurnAborted.
        turn.take_for_conditional_stop()
    }

    pub(crate) async fn try_finish_running(
        &self,
        expected: &TurnContext,
        can_continue: bool,
    ) -> (FinishTurnDecision, bool, bool) {
        let mut active = self.active_turn.lock().await;
        let Some(active_turn) = active.as_mut() else {
            return (FinishTurnDecision::NoMatchingTurn, false, false);
        };
        let Some(running) = active_turn.running_for(expected) else {
            return (FinishTurnDecision::NoMatchingTurn, false, false);
        };
        let sampling_interrupted = active_turn
            .sampling_interrupt
            .as_ref()
            .is_some_and(SamplingInterrupt::is_requested);
        if can_continue && !sampling_interrupted && running.pending_input.has_follow_up() {
            return (FinishTurnDecision::Continue, sampling_interrupted, false);
        }
        let unadmitted_review = matches!(running.admission, TurnAdmission::Pending)
            && running.kind == TurnKind::Review;
        let Some(closing) = active_turn.finish() else {
            return (FinishTurnDecision::NoMatchingTurn, false, false);
        };
        (
            FinishTurnDecision::Finish(closing),
            sampling_interrupted,
            unadmitted_review,
        )
    }

    // ---- Suspension ----

    pub(crate) async fn suspend_if_ready(
        &self,
        ready: impl FnOnce(&RunningTurn) -> bool,
        expected_hosted_context: Option<&Arc<TurnContext>>,
    ) -> CodexResult<SuspendDecision> {
        let mut active = self.active_turn.lock().await;
        let Some(active_turn) = active.as_ref() else {
            return Ok(SuspendDecision::NotActive);
        };
        let Some(running) = active_turn.running() else {
            return Ok(SuspendDecision::NotActive);
        };
        if !ready(running)
            || expected_hosted_context
                .is_some_and(|context| !Arc::ptr_eq(&running.turn_context, context))
        {
            return Ok(SuspendDecision::UnsupportedTask);
        }
        let turn = active.take().and_then(ActiveTurn::detach).ok_or_else(|| {
            CodexErr::Fatal("accepted root turn suspension had no running task".to_string())
        })?;
        // A late reply can wake an idle root while we save the suspended prompt.
        // Close admission before anyone can observe the empty slot.
        self.close_admission();
        Ok(SuspendDecision::Suspended(turn))
    }

    // ---- Prompts & TurnState ----

    pub(crate) async fn bind_prompt<T>(
        &self,
        bind: impl FnOnce(&Prompts) -> Option<T>,
    ) -> Option<T> {
        let active = self.active_turn.lock().await;
        bind(&active.as_ref()?.prompts)
    }

    pub(crate) async fn record_tool_call(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<(), codex_tools::FunctionCallError> {
        use crate::function_tool::OrCancelToolExt;
        let mut active = self
            .active_turn
            .lock()
            .or_cancel_tool(cancellation)
            .await?;
        if let Some(active_turn) = active.as_mut() {
            let mut turn_state = active_turn
                .turn_state
                .lock()
                .or_cancel_tool(cancellation)
                .await?;
            turn_state.tool_calls = turn_state.tool_calls.saturating_add(1);
        }
        Ok(())
    }

    // ---- Input queue activity ----

    pub(crate) async fn subscribe_input_activity(
        &self,
        input_queue: &InputQueue,
        matches: impl FnOnce(&TurnContext) -> bool,
    ) -> (
        tokio::sync::watch::Receiver<InputQueueActivity>,
        Option<InputQueueActivity>,
    ) {
        let (activity, pending) = {
            let active = self.active_turn.lock().await;
            let activity = input_queue.subscribe_activity();
            let pending = active
                .as_ref()
                .and_then(ActiveTurn::running)
                .filter(|running| matches(&running.turn_context))
                .and_then(|running| running.pending_input.pending_activity());
            (activity, pending)
        };
        (activity, input_queue.pending_activity(pending))
    }

    pub(crate) async fn has_input_for_sampling(
        &self,
        input_queue: &InputQueue,
        context: &TurnContext,
    ) -> CodexResult<bool> {
        let active = self.active_turn.lock().await;
        let running = active
            .as_ref()
            .and_then(|turn| turn.running_for(context))
            .ok_or(CodexErr::TurnAborted)?;
        if running.pending_input.mail_deferred() {
            return Ok(false);
        }
        if !running.pending_input.is_empty() {
            return Ok(true);
        }
        Ok(input_queue.has_pending_mailbox_items())
    }

    pub(crate) async fn take_for_sampling(
        &self,
        input_queue: &InputQueue,
        context: &TurnContext,
    ) -> CodexResult<Vec<InputQueueEntry>> {
        let mut active = self.active_turn.lock().await;
        let running = active
            .as_mut()
            .and_then(|turn| turn.running_for_mut(context))
            .ok_or(CodexErr::TurnAborted)?;
        Ok(input_queue.take_eligible(running))
    }

    pub(crate) async fn enqueue_if_input_open<T>(
        &self,
        input: Vec<T>,
        enqueue: impl FnOnce(&mut TurnInputQueue, Vec<T>),
    ) -> Result<(), Vec<T>> {
        let mut active = self.active_turn.lock().await;
        let Some(queue) = active.as_mut().and_then(ActiveTurn::input_mut) else {
            return Err(input);
        };
        enqueue(queue, input);
        Ok(())
    }

    pub(crate) async fn enqueue_if_running<T>(
        &self,
        input: Vec<T>,
        enqueue: impl FnOnce(&mut TurnInputQueue, Vec<T>),
    ) -> Result<(), Vec<T>> {
        let mut active = self.active_turn.lock().await;
        let Some(running) = active.as_mut().and_then(ActiveTurn::running_mut) else {
            return Err(input);
        };
        enqueue(&mut running.pending_input, input);
        Ok(())
    }

    pub(crate) async fn watch_user_input(
        &self,
        context: &TurnContext,
        interrupt: CancellationToken,
    ) -> Option<Arc<CancellationToken>> {
        let mut active = self.active_turn.lock().await;
        let running = active
            .as_mut()
            .and_then(|turn| turn.running_for_mut(context))?;
        if running.pending_input.has_user_input() {
            interrupt.cancel();
            return None;
        }
        let interrupt = Arc::new(interrupt);
        running.pending_input.set_preempt(Arc::downgrade(&interrupt));
        Some(interrupt)
    }

    pub(crate) async fn set_mail_deferred(
        &self,
        context: &TurnContext,
        deferred: impl FnOnce(&TurnInputQueue) -> bool,
    ) {
        let mut active = self.active_turn.lock().await;
        if let Some(running) = active
            .as_mut()
            .and_then(|turn| turn.running_for_mut(context))
        {
            let value = deferred(&running.pending_input);
            running.pending_input.set_mail_deferred(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::session::Session;
    use crate::session::tests::make_session_and_context;
    use codex_diagnostics::Gauge;
    static TEST_ACTIVE_TURNS: Gauge = Gauge::new("test.turns.active");
    use codex_protocol::protocol::TurnAbortReason;
    use codex_user_input::ResolvedUserInput;
    use futures::FutureExt;
    use pretty_assertions::assert_eq;
    use tokio_util::task::AbortOnDropHandle;

    async fn install_running_turn(
        coordinator: &TurnCoordinator,
        turn_context: Arc<TurnContext>,
        kind: TurnKind,
        admission: TurnAdmission,
    ) -> (CancellationToken, CancellationToken) {
        let cancel = CancellationToken::new();
        let mcp_cancel = CancellationToken::new();
        let handle = AbortOnDropHandle::new(tokio::spawn(std::future::pending::<()>()));
        let slot_released = coordinator.track_worker_slot(/*enabled*/ true);
        let cancel_clone = cancel.clone();
        let mcp_clone = mcp_cancel.clone();
        coordinator
            .mutate(|active| {
                let turn = active.insert(ActiveTurn::default());
                assert!(turn.try_bind(&turn_context.sub_id));
                turn.install(|pending_input| RunningTurn {
                    pending_input,
                    span_link: None,
                    kind,
                    cancellation_token: cancel_clone,
                    mcp_elicitation_cancellation: mcp_clone,
                    handle,
                    turn_context,
                    admission,
                    slot_released,
                    outcome_handoff: None,
                    _diagnostics_guard: TEST_ACTIVE_TURNS.track(),
                    _timer: None,
                });
            })
            .await;
        (cancel, mcp_cancel)
    }

    #[tokio::test]
    async fn reservation_drop_rolls_back_inactive_slot_automatically() {
        let coordinator = TurnCoordinator::new();
        let reservation = coordinator
            .try_reserve_if(/*from_recorded_mail*/ false, async |_| Ok(Ok(())))
            .await
            .unwrap()
            .unwrap();
        assert!(coordinator.has_turn().await);
        assert_eq!(
            coordinator.admission_state().await,
            TurnAdmissionState::Pending { turn_id: None }
        );

        // Second reservation is rejected while the first owns the slot.
        assert!(matches!(
            coordinator
                .try_reserve_if(/*from_recorded_mail*/ false, async |_| Ok(Ok(())))
                .await
                .unwrap(),
            Err(NotSubmittedReason::NotIdle)
        ));

        // Dropping an uncommitted reservation releases the slot automatically.
        drop(reservation);
        assert!(!coordinator.has_turn().await);
        assert_eq!(coordinator.admission_state().await, TurnAdmissionState::Idle);
    }

    #[tokio::test]
    async fn committed_reservation_drop_preserves_running_turn() {
        let (_session, turn_context) = make_session_and_context().await;
        let turn_context = Arc::new(turn_context);
        let coordinator = TurnCoordinator::new();
        let mut reservation = coordinator
            .try_reserve_if(/*from_recorded_mail*/ false, async |_| Ok(Ok(())))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            coordinator
                .try_bind_turn(&turn_context.sub_id, Some(reservation.turn_state()))
                .await,
            BindTurnResult::Bound(_)
        ));
        let handle = AbortOnDropHandle::new(tokio::spawn(std::future::pending::<()>()));
        coordinator
            .mutate(|active| {
                let turn = active.as_mut().unwrap();
                turn.install(|pending_input| RunningTurn {
                    pending_input,
                    span_link: None,
                    kind: TurnKind::Regular,
                    cancellation_token: CancellationToken::new(),
                    mcp_elicitation_cancellation: CancellationToken::new(),
                    handle,
                    turn_context: Arc::clone(&turn_context),
                    admission: TurnAdmission::Granted { _guard: None },
                    slot_released: None,
                    outcome_handoff: None,
                    _diagnostics_guard: TEST_ACTIVE_TURNS.track(),
                    _timer: None,
                });
            })
            .await;
        reservation.commit();
        drop(reservation);

        assert!(coordinator.has_turn().await);
        assert_eq!(
            coordinator.admission_state().await,
            TurnAdmissionState::Admitted {
                turn_id: turn_context.sub_id.clone()
            }
        );
    }

    #[tokio::test]
    async fn explicit_rollback_is_idempotent_with_drop() {
        let coordinator = TurnCoordinator::new();
        let reservation = coordinator
            .try_reserve_if(/*from_recorded_mail*/ false, async |_| Ok(Ok(())))
            .await
            .unwrap()
            .unwrap();
        let state = Arc::clone(reservation.turn_state());
        assert!(reservation.rollback().await);
        assert!(!coordinator.has_turn().await);
        assert!(!coordinator.clear_inactive_turn(&state).await);
    }

    #[tokio::test]
    async fn sampling_interrupt_cancels_tools_and_snapshots_worker_slots_without_hard_abort() {
        let (_session, turn_context) = make_session_and_context().await;
        let turn_context = Arc::new(turn_context);
        let coordinator = TurnCoordinator::new();
        let (_cancel, mcp_cancel) = install_running_turn(
            &coordinator,
            Arc::clone(&turn_context),
            TurnKind::Regular,
            TurnAdmission::Granted { _guard: None },
        )
        .await;

        let tools = CancellationToken::new();
        coordinator
            .register_sampling_interrupt(&turn_context, &tools)
            .await
            .unwrap();
        assert!(!coordinator.is_sampling_interrupt_requested(&turn_context).await);

        let (slot_tx, slot_rx) = oneshot::channel();
        let mut marked = false;
        let outcome = coordinator
            .request_interrupt(Some(slot_tx), /*wake_on_agent_messages*/ false, || marked = true)
            .await;
        assert!(matches!(outcome, InterruptOutcome::SamplingCancelled { .. }));
        assert!(!marked, "sampling interrupt must not hard-abort the turn");
        assert!(tools.is_cancelled());
        assert!(mcp_cancel.is_cancelled());
        assert!(coordinator.is_sampling_interrupt_requested(&turn_context).await);
        assert!(coordinator.unregister_sampling_interrupt(&turn_context).await);
        assert!(coordinator.has_turn().await);

        // Snapshot contains the active worker slot.
        let slots = slot_rx.await.unwrap();
        assert!(!slots.is_empty());

        // Duplicate request is a no-op.
        let second = coordinator
            .request_interrupt(None, false, || marked = true)
            .await;
        assert!(matches!(second, InterruptOutcome::AlreadyRequested));
        assert!(!marked);
    }

    #[tokio::test]
    async fn request_interrupt_without_sampler_claims_hard_abort() {
        let (_session, turn_context) = make_session_and_context().await;
        let turn_context = Arc::new(turn_context);
        let coordinator = TurnCoordinator::new();
        install_running_turn(
            &coordinator,
            Arc::clone(&turn_context),
            TurnKind::Regular,
            TurnAdmission::Granted { _guard: None },
        )
        .await;

        let mut marked = false;
        let outcome = coordinator
            .request_interrupt(None, /*wake_on_agent_messages*/ false, || marked = true)
            .await;
        assert!(marked);
        assert!(matches!(
            outcome,
            InterruptOutcome::HardAbort {
                had_active_turn: true,
                closing: Some(_),
            }
        ));
        assert!(!coordinator.has_turn().await);
    }

    #[tokio::test]
    async fn conditional_stop_checks_empty_queue_and_preserves_finishing_slot() {
        let (_session, turn_context) = make_session_and_context().await;
        let turn_context = Arc::new(turn_context);
        let coordinator = TurnCoordinator::new();
        install_running_turn(
            &coordinator,
            Arc::clone(&turn_context),
            TurnKind::Regular,
            TurnAdmission::Granted { _guard: None },
        )
        .await;

        // Wrong turn id does not stop.
        assert!(
            coordinator
                .try_conditional_stop("wrong", || false, false, || panic!("must not mark"))
                .await
                .is_none()
        );
        // Pending mailbox prevents conditional stop.
        assert!(
            coordinator
                .try_conditional_stop(&turn_context.sub_id, || true, false, || panic!("must not mark"))
                .await
                .is_none()
        );
        // Empty queue + matching id stops while holding the finishing slot.
        let mut marked = false;
        let closing = coordinator
            .try_conditional_stop(&turn_context.sub_id, || false, false, || marked = true)
            .await
            .expect("conditional stop should succeed");
        assert!(marked);
        assert!(coordinator.has_turn().await);
        assert!(coordinator.clear_inactive_turn(&closing.state).await);
        assert!(!coordinator.has_turn().await);
    }

    #[tokio::test]
    async fn finish_running_respects_follow_up_and_sampling_interrupt() {
        let (_session, turn_context) = make_session_and_context().await;
        let turn_context = Arc::new(turn_context);
        let coordinator = TurnCoordinator::new();
        install_running_turn(
            &coordinator,
            Arc::clone(&turn_context),
            TurnKind::Regular,
            TurnAdmission::Granted { _guard: None },
        )
        .await;

        // Enqueue follow-up input -> try_finish_running continues.
        coordinator
            .enqueue_if_running(
                vec![super::super::input_queue::TurnInput::UserInput {
                    content: vec![ResolvedUserInput::text("steer".to_string())],
                    client_id: None,
                    metadata: Default::default(),
                }],
                |queue, items| queue.extend(items),
            )
            .await
            .unwrap();
        let (decision, _, _) = coordinator
            .try_finish_running(&turn_context, /*can_continue*/ true)
            .await;
        assert!(matches!(decision, FinishTurnDecision::Continue));

        // Requesting sampling interrupt forces finish despite queued follow-up.
        let tools = CancellationToken::new();
        coordinator
            .register_sampling_interrupt(&turn_context, &tools)
            .await
            .unwrap();
        let _ = coordinator.request_interrupt(None, false, || {}).await;
        let (decision, sampling_interrupted, _) = coordinator
            .try_finish_running(&turn_context, /*can_continue*/ true)
            .await;
        assert!(sampling_interrupted);
        assert!(matches!(decision, FinishTurnDecision::Finish(_)));
    }

    #[tokio::test]
    async fn suspend_detaches_running_turn_and_closes_admission_atomically() {
        let (_session, turn_context) = make_session_and_context().await;
        let turn_context = Arc::new(turn_context);
        let coordinator = TurnCoordinator::new();
        install_running_turn(
            &coordinator,
            Arc::clone(&turn_context),
            TurnKind::Compact,
            TurnAdmission::Granted { _guard: None },
        )
        .await;

        // Predicate rejection leaves turn running and admission open.
        let outcome = coordinator
            .suspend_if_ready(|r| r.kind == TurnKind::Regular, None)
            .await
            .unwrap();
        assert!(matches!(outcome, SuspendDecision::UnsupportedTask));
        assert!(coordinator.has_turn().await);
        assert!(!coordinator.is_admission_closed());

        // Matching predicate detaches turn AND fences subsequent reservations.
        let outcome = coordinator
            .suspend_if_ready(|r| r.kind == TurnKind::Compact, Some(&turn_context))
            .await
            .unwrap();
        assert!(matches!(outcome, SuspendDecision::Suspended(_)));
        assert!(!coordinator.has_turn().await);
        assert!(coordinator.is_admission_closed());
        assert!(matches!(
            coordinator
                .try_reserve_if(/*from_recorded_mail*/ false, async |_| Ok(Ok(())))
                .await
                .unwrap(),
            Err(NotSubmittedReason::ServerDraining)
        ));
    }

    #[tokio::test]
    async fn with_turn_and_does_not_hold_turn_lock_while_waiting_for_other_lock() {
        let coordinator = TurnCoordinator::new();
        let other = Mutex::new(0usize);
        let guard = other.lock().await;
        let fut = coordinator.with_turn_and(&other, |active, val| {
            *val += 1;
            active.is_some()
        });
        tokio::pin!(fut);
        assert!(fut.as_mut().now_or_never().is_none());
        // The turn slot stays unlocked while `other` is contended.
        assert!(!coordinator.has_turn().await);
        drop(guard);
        assert!(!fut.await);
        assert_eq!(*other.lock().await, 1);
    }

    #[tokio::test]
    async fn claim_abort_marks_interrupted_and_detaches() {
        let (_session, turn_context) = make_session_and_context().await;
        let turn_context = Arc::new(turn_context);
        let coordinator = TurnCoordinator::new();
        install_running_turn(
            &coordinator,
            Arc::clone(&turn_context),
            TurnKind::Regular,
            TurnAdmission::Granted { _guard: None },
        )
        .await;
        let mut marked = false;
        let (had_turn, closing) = coordinator
            .claim_abort(&TurnAbortReason::Interrupted, false, || marked = true)
            .await;
        assert!(had_turn);
        assert!(marked);
        assert!(closing.is_some());
        assert!(!coordinator.has_turn().await);
        let _ = Session::turn_starts_closed;
    }
}
