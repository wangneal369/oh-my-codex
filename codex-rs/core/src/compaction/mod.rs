//! Deep compaction coordinator owning strategy dispatch, single lifecycle envelopes,
//! Remote V2 -> Local auto-downgrade, and shared retention helpers.

mod model_fallback;
mod pending_input;
mod retained_tool_outputs;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use omc_analytics::CompactionImplementation;
use omc_analytics::CompactionPhase;
use omc_analytics::CompactionReason;
use omc_analytics::CompactionStatus;
use omc_analytics::CompactionTrigger;
use omc_features::Feature;
use omc_model_provider::RemoteCompactionSupport;
use omc_protocol::error::CodexErr;
use omc_protocol::error::CodexErrorDetails;
use omc_protocol::error::Result as CodexResult;
use omc_protocol::items::TurnItem;
use omc_protocol::protocol::EventMsg;
use tokio_util::sync::CancellationToken;
use tracing::trace_span;

use crate::client::ModelClientSession;
use crate::compact::CompactionAnalyticsAttempt;
use crate::compact::CompactionAnalyticsDetails;
use crate::compact::compaction_status_from_result;
use crate::compact_remote_v2::BackgroundCompactionCandidate;
use crate::compact_remote_v2::CompactionFallback;
use crate::context::world_state::WorldState;
use crate::hook_runtime::PostCompactHookOutcome;
use crate::hook_runtime::PreCompactHookOutcome;
use crate::hook_runtime::run_post_compact_hooks;
use crate::hook_runtime::run_pre_compact_hooks;
use crate::responses_metadata::CompactionTurnMetadata;
use crate::responses_retry::terminal_error_event;
use crate::session::session::Session;
use crate::session::step_context::StepContext;
use crate::session::turn_context::TurnContext;
use crate::tasks::emit_compact_metric;

pub(crate) use model_fallback::record_model_fallback;
pub(crate) use model_fallback::should_retry_with_current_model;
pub(crate) use pending_input::MAX_RETAINED_AGENT_MESSAGE_TOKENS;
pub(crate) use pending_input::insert_summary;
pub(crate) use pending_input::is_retained_pending_mail;
pub(crate) use pending_input::pending_mail_sequence;
pub(crate) use retained_tool_outputs::is_retained_tool_output;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompactionStrategy {
    TokenBudget,
    RemoteV2,
    Local,
}

/// Outcome of a single Remote V2 compaction attempt executed inside the coordinator's envelope.
pub(crate) enum RemoteAttemptOutcome {
    /// Compaction completed (`true` if replacement history was installed, `false` if skipped).
    Completed { installed: bool, interrupted: bool },
    /// Upstream rejected Remote V2 (400/404/422 or zero items); downgrade to Local within same envelope.
    UnsupportedFallback(CodexErr),
    /// Non-downgrade failure (or interrupted failure).
    Failed { error: CodexErr, interrupted: bool },
}

pub(crate) struct RemoteAttemptReport {
    pub(crate) outcome: RemoteAttemptOutcome,
    pub(crate) analytics_details: CompactionAnalyticsDetails,
}

type DriverFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Internal seam separating compaction lifecycle & downgrade state transitions from session I/O.
/// Two adapters satisfy this seam: production [`SessionCompactionDriver`] and in-memory test fakes.
trait CompactionDriver: Send {
    fn select_strategy(&self) -> CompactionStrategy;
    fn has_candidate(&self) -> bool;
    fn defer_item_start(&self) -> bool;
    fn phase(&self) -> CompactionPhase;
    fn emit_metric(&self, implementation: &'static str);
    fn mark_remote_v2_unsupported(&self);

    fn run_pre_hooks(&mut self) -> DriverFuture<'_, PreCompactHookOutcome>;
    fn run_post_hooks(&mut self) -> DriverFuture<'_, PostCompactHookOutcome>;
    fn start_compaction_item(&mut self) -> DriverFuture<'_, TurnItem>;
    fn complete_compaction_item(&mut self, item: TurnItem) -> DriverFuture<'_, ()>;

    fn install_token_budget_window<'a>(&'a mut self, item: &'a TurnItem) -> DriverFuture<'a, ()>;
    fn attempt_remote_v2<'a>(
        &'a mut self,
        started_item: Option<&'a TurnItem>,
    ) -> DriverFuture<'a, RemoteAttemptReport>;
    fn attempt_local(&mut self, started_item: Option<TurnItem>) -> DriverFuture<'_, CodexResult<()>>;

    fn record_analytics<'a>(
        &'a mut self,
        implementation: CompactionImplementation,
        status: CompactionStatus,
        error: Option<&'a CodexErr>,
        details: CompactionAnalyticsDetails,
    ) -> DriverFuture<'a, ()>;
    fn finish_compaction(&mut self, result: CodexResult<bool>) -> CodexResult<bool>;
    fn report_terminal_error<'a>(
        &'a mut self,
        error: &'a CodexErr,
        message_prefix: Option<&'static str>,
    ) -> DriverFuture<'a, ()>;
}

/// Executes a foreground compaction request through one unified lifecycle envelope:
/// pre-hooks run once, `ContextCompaction` item starts/completes once (even across
/// Remote V2 -> Local downgrade), and post-hooks / analytics / error reporting run once.
async fn execute_foreground_lifecycle<D: CompactionDriver>(driver: &mut D) -> CodexResult<bool> {
    let strategy = driver.select_strategy();
    match strategy {
        CompactionStrategy::TokenBudget => {
            if let PreCompactHookOutcome::Stopped = driver.run_pre_hooks().await {
                return Err(CodexErr::TurnAborted);
            }
            let item = driver.start_compaction_item().await;
            driver.install_token_budget_window(&item).await;
            driver.complete_compaction_item(item).await;
            if let PostCompactHookOutcome::Stopped = driver.run_post_hooks().await {
                return Err(CodexErr::TurnAborted);
            }
            Ok(true)
        }
        CompactionStrategy::RemoteV2 => {
            if let PreCompactHookOutcome::Stopped = driver.run_pre_hooks().await {
                let error = CodexErr::TurnAborted;
                driver
                    .record_analytics(
                        CompactionImplementation::ResponsesCompactionV2,
                        CompactionStatus::Interrupted,
                        Some(&error),
                        CompactionAnalyticsDetails::default(),
                    )
                    .await;
                return Err(error);
            }
            if !driver.has_candidate() {
                driver.emit_metric("remote_v2");
            }
            let started_item = if !driver.has_candidate() && !driver.defer_item_start() {
                Some(driver.start_compaction_item().await)
            } else {
                None
            };
            let report = driver.attempt_remote_v2(started_item.as_ref()).await;
            match report.outcome {
                RemoteAttemptOutcome::Completed {
                    installed: false,
                    interrupted: false,
                } => {
                    if let Some(item) = started_item {
                        driver.complete_compaction_item(item).await;
                    }
                    Ok(false)
                }
                RemoteAttemptOutcome::Completed {
                    installed,
                    interrupted,
                } => {
                    if !interrupted {
                        if driver.has_candidate() && installed {
                            driver.emit_metric("remote_v2");
                        }
                        if let PostCompactHookOutcome::Stopped = driver.run_post_hooks().await {
                            driver
                                .record_analytics(
                                    CompactionImplementation::ResponsesCompactionV2,
                                    CompactionStatus::Succeeded,
                                    /*error*/ None,
                                    report.analytics_details,
                                )
                                .await;
                            return Err(CodexErr::TurnAborted);
                        }
                    }
                    driver
                        .record_analytics(
                            CompactionImplementation::ResponsesCompactionV2,
                            CompactionStatus::Succeeded,
                            /*error*/ None,
                            report.analytics_details,
                        )
                        .await;
                    let result = if interrupted {
                        Err(CodexErr::TurnAborted)
                    } else {
                        Ok(installed)
                    };
                    settle_compaction_result(
                        driver,
                        result,
                        Some("Error running remote compact task"),
                    )
                    .await
                }
                RemoteAttemptOutcome::UnsupportedFallback(err) => {
                    driver.mark_remote_v2_unsupported();
                    driver
                        .record_analytics(
                            CompactionImplementation::ResponsesCompactionV2,
                            CompactionStatus::Failed,
                            Some(&err),
                            report.analytics_details,
                        )
                        .await;
                    driver.emit_metric("local");
                    execute_local_after_pre_hooks(driver, started_item).await
                }
                RemoteAttemptOutcome::Failed { error, interrupted } => {
                    let status = if matches!(
                        error.details(),
                        CodexErrorDetails::TurnAborted | CodexErrorDetails::Interrupted
                    ) {
                        CompactionStatus::Interrupted
                    } else {
                        CompactionStatus::Failed
                    };
                    driver
                        .record_analytics(
                            CompactionImplementation::ResponsesCompactionV2,
                            status,
                            Some(&error),
                            report.analytics_details,
                        )
                        .await;
                    let result = if interrupted {
                        Err(CodexErr::TurnAborted)
                    } else {
                        Err(error)
                    };
                    settle_compaction_result(
                        driver,
                        result,
                        Some("Error running remote compact task"),
                    )
                    .await
                }
            }
        }
        CompactionStrategy::Local => {
            if let PreCompactHookOutcome::Stopped = driver.run_pre_hooks().await {
                let error = CodexErr::TurnAborted;
                driver
                    .record_analytics(
                        CompactionImplementation::Responses,
                        CompactionStatus::Interrupted,
                        Some(&error),
                        CompactionAnalyticsDetails::default(),
                    )
                    .await;
                return Err(error);
            }
            driver.emit_metric("local");
            execute_local_after_pre_hooks(driver, /*started_item*/ None).await
        }
    }
}

async fn execute_local_after_pre_hooks<D: CompactionDriver>(
    driver: &mut D,
    started_item: Option<TurnItem>,
) -> CodexResult<bool> {
    let result = driver.attempt_local(started_item).await;
    let status = compaction_status_from_result(&result);
    if result.is_ok()
        && let PostCompactHookOutcome::Stopped = driver.run_post_hooks().await
    {
        driver
            .record_analytics(
                CompactionImplementation::Responses,
                status,
                /*error*/ None,
                CompactionAnalyticsDetails::default(),
            )
            .await;
        return Err(CodexErr::TurnAborted);
    }
    driver
        .record_analytics(
            CompactionImplementation::Responses,
            status,
            result.as_ref().err(),
            CompactionAnalyticsDetails::default(),
        )
        .await;
    settle_compaction_result(driver, result.map(|()| true), /*message_prefix*/ None).await
}

async fn settle_compaction_result<D: CompactionDriver>(
    driver: &mut D,
    result: CodexResult<bool>,
    message_prefix: Option<&'static str>,
) -> CodexResult<bool> {
    let phase = driver.phase();
    let result = driver.finish_compaction(result);
    if let Err(err) = &result
        && !matches!(phase, CompactionPhase::PostTurn)
        && !matches!(err.details(), CodexErrorDetails::Interrupted)
        && !crate::tasks::ends_turn_as_interrupted(err)
    {
        driver.report_terminal_error(err, message_prefix).await;
    }
    result
}

struct SessionCompactionDriver<'a> {
    sess: Arc<Session>,
    step_context: Arc<StepContext>,
    replacement_step_context: Arc<StepContext>,
    client_session: Option<&'a mut ModelClientSession>,
    world_state: Arc<WorldState>,
    trigger: CompactionTrigger,
    reason: CompactionReason,
    phase: CompactionPhase,
    candidate: Option<Box<BackgroundCompactionCandidate>>,
    fallback: CompactionFallback,
    strategy_override: Option<CompactionStrategy>,
    remote_attempt: Option<CompactionAnalyticsAttempt>,
    local_attempt: Option<CompactionAnalyticsAttempt>,
}

impl<'a> SessionCompactionDriver<'a> {
    #[allow(clippy::too_many_arguments)]
    async fn new(
        sess: Arc<Session>,
        step_context: Arc<StepContext>,
        replacement_step_context: Arc<StepContext>,
        client_session: Option<&'a mut ModelClientSession>,
        world_state: Arc<WorldState>,
        trigger: CompactionTrigger,
        reason: CompactionReason,
        phase: CompactionPhase,
        candidate: Option<Box<BackgroundCompactionCandidate>>,
        fallback: CompactionFallback,
        strategy_override: Option<CompactionStrategy>,
    ) -> Self {
        let turn_context = &step_context.turn;
        let remote_attempt = Some(
            CompactionAnalyticsAttempt::begin(
                sess.as_ref(),
                turn_context.as_ref(),
                trigger,
                reason,
                CompactionImplementation::ResponsesCompactionV2,
                phase,
            )
            .await,
        );
        let local_attempt = Some(
            CompactionAnalyticsAttempt::begin(
                sess.as_ref(),
                turn_context.as_ref(),
                trigger,
                reason,
                CompactionImplementation::Responses,
                phase,
            )
            .await,
        );
        Self {
            sess,
            step_context,
            replacement_step_context,
            client_session,
            world_state,
            trigger,
            reason,
            phase,
            candidate,
            fallback,
            strategy_override,
            remote_attempt,
            local_attempt,
        }
    }

    fn manual_flag(&self) -> bool {
        matches!(self.trigger, CompactionTrigger::Manual)
    }
}

impl CompactionDriver for SessionCompactionDriver<'_> {
    fn select_strategy(&self) -> CompactionStrategy {
        if let Some(strategy) = self.strategy_override {
            return strategy;
        }
        if self
            .replacement_step_context
            .turn
            .config
            .features
            .enabled(Feature::TokenBudget)
        {
            return CompactionStrategy::TokenBudget;
        }
        match self
            .sess
            .effective_remote_compaction_support(&self.step_context.turn)
        {
            RemoteCompactionSupport::V2 => CompactionStrategy::RemoteV2,
            RemoteCompactionSupport::Unsupported => CompactionStrategy::Local,
        }
    }

    fn has_candidate(&self) -> bool {
        self.candidate.is_some()
    }

    fn defer_item_start(&self) -> bool {
        self.sess
            .defer_compaction_start(&self.step_context.turn, self.phase)
    }

    fn phase(&self) -> CompactionPhase {
        self.phase
    }

    fn emit_metric(&self, implementation: &'static str) {
        emit_compact_metric(
            &self.sess.services.session_telemetry,
            implementation,
            self.manual_flag(),
        );
    }

    fn mark_remote_v2_unsupported(&self) {
        self.sess.mark_remote_compaction_v2_unsupported();
    }

    fn run_pre_hooks(&mut self) -> DriverFuture<'_, PreCompactHookOutcome> {
        Box::pin(run_pre_compact_hooks(
            &self.sess,
            &self.step_context.turn,
            self.trigger,
        ))
    }

    fn run_post_hooks(&mut self) -> DriverFuture<'_, PostCompactHookOutcome> {
        Box::pin(run_post_compact_hooks(
            &self.sess,
            &self.step_context.turn,
            self.trigger,
        ))
    }

    fn start_compaction_item(&mut self) -> DriverFuture<'_, TurnItem> {
        Box::pin(async move {
            let item = crate::compact::new_compaction_item(&self.sess);
            self.sess
                .emit_turn_item_started(&self.step_context.turn, &item)
                .await;
            item
        })
    }

    fn complete_compaction_item(&mut self, item: TurnItem) -> DriverFuture<'_, ()> {
        Box::pin(async move {
            self.sess
                .emit_turn_item_completed(&self.step_context.turn, item)
                .await;
        })
    }

    fn install_token_budget_window<'a>(&'a mut self, item: &'a TurnItem) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let turn_context = &self.replacement_step_context.turn;
            let trace = self
                .sess
                .services
                .rollout_thread_trace
                .compaction_trace_context(
                    &turn_context.sub_id,
                    item.id(),
                    &turn_context.model_info().slug,
                    &turn_context.provider.info().name,
                );
            self.sess
                .start_new_context_window(
                    &self.replacement_step_context,
                    Arc::clone(&self.world_state),
                    &trace,
                )
                .await;
        })
    }

    fn attempt_remote_v2<'a>(
        &'a mut self,
        started_item: Option<&'a TurnItem>,
    ) -> DriverFuture<'a, RemoteAttemptReport> {
        let candidate = self.candidate.take();
        let metadata = CompactionTurnMetadata::new(
            self.trigger,
            self.reason,
            CompactionImplementation::ResponsesCompactionV2,
            self.phase,
        );
        Box::pin(crate::compact_remote_v2::execute_remote_compaction_attempt(
            &self.sess,
            &self.step_context,
            &self.replacement_step_context,
            self.client_session.as_deref_mut(),
            Arc::clone(&self.world_state),
            metadata,
            started_item,
            candidate,
            self.fallback,
        ))
    }

    fn attempt_local(
        &mut self,
        started_item: Option<TurnItem>,
    ) -> DriverFuture<'_, CodexResult<()>> {
        let metadata = CompactionTurnMetadata::new(
            self.trigger,
            self.reason,
            CompactionImplementation::Responses,
            self.phase,
        );
        Box::pin(async move {
            crate::compact::execute_local_compaction_attempt(
                Arc::clone(&self.sess),
                Arc::clone(&self.step_context),
                Arc::clone(&self.replacement_step_context),
                Arc::clone(&self.world_state),
                metadata,
                started_item,
            )
            .await
            .map(|_| ())
        })
    }

    fn record_analytics<'a>(
        &'a mut self,
        implementation: CompactionImplementation,
        status: CompactionStatus,
        error: Option<&'a CodexErr>,
        details: CompactionAnalyticsDetails,
    ) -> DriverFuture<'a, ()> {
        let attempt = match implementation {
            CompactionImplementation::ResponsesCompactionV2 => self.remote_attempt.take(),
            CompactionImplementation::Responses => self.local_attempt.take(),
        };
        Box::pin(async move {
            if let Some(attempt) = attempt {
                attempt
                    .track(self.sess.as_ref(), status, error, details)
                    .await;
            }
        })
    }

    fn finish_compaction(&mut self, result: CodexResult<bool>) -> CodexResult<bool> {
        self.sess
            .finish_compaction(&self.step_context.turn, self.phase, result)
    }

    fn report_terminal_error<'a>(
        &'a mut self,
        error: &'a CodexErr,
        message_prefix: Option<&'static str>,
    ) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            self.sess
                .track_turn_codex_error(self.step_context.turn.as_ref(), error);
            // Pre-turn failures are reported by run_turn after preserving the incoming prompt.
            if !matches!(self.phase, CompactionPhase::PreTurn) {
                let event = EventMsg::Error(terminal_error_event(
                    error,
                    message_prefix.map(str::to_owned),
                ));
                self.sess
                    .send_event(self.step_context.turn.as_ref(), event)
                    .await;
            }
        })
    }
}

/// Deep module coordinating all foreground compaction entry points.
pub(crate) struct CompactionCoordinator;

impl CompactionCoordinator {
    /// Returns the error-message prefix matching the session's active compaction strategy.
    pub(crate) fn error_message_prefix(
        sess: &Session,
        turn_context: &TurnContext,
    ) -> Option<String> {
        match sess.effective_remote_compaction_support(turn_context) {
            RemoteCompactionSupport::V2 => Some("Error running remote compact task".to_string()),
            RemoteCompactionSupport::Unsupported => None,
        }
    }

    /// Runs a standalone manual `/compact` turn through the unified compaction lifecycle.
    pub(crate) async fn run_manual(
        sess: Arc<Session>,
        ctx: Arc<TurnContext>,
        cancellation_token: CancellationToken,
    ) -> CodexResult<()> {
        let _profile_guard = ctx.turn_timing_state.begin_compaction();
        let _compaction_span = trace_span!(
            "codex.compaction",
            codex.turn.phase = "compaction",
            conversation.id = %sess.thread_id,
            turn.id = %ctx.sub_id,
        );
        // Preparation errors must reach turn completion, which reports them to the client.
        sess.check_rollout_budget()?;
        let step_context = sess
            .capture_step_context(Arc::clone(&ctx), &cancellation_token)
            .await?;
        let world_state = Arc::new(
            sess.build_world_state_for_step(&step_context, /*new_window*/ true)
                .await?,
        );
        if ctx.config.features.enabled(Feature::TokenBudget) {
            // Preparing the context may wait; this reset never sends a model request.
            sess.check_rollout_budget()?;
        }

        let mut driver = SessionCompactionDriver::new(
            Arc::clone(&sess),
            Arc::clone(&step_context),
            step_context,
            /*client_session*/ None,
            world_state,
            CompactionTrigger::Manual,
            CompactionReason::UserRequested,
            CompactionPhase::StandaloneTurn,
            /*candidate*/ None,
            CompactionFallback::Foreground,
            /*strategy_override*/ None,
        )
        .await;
        let result = execute_foreground_lifecycle(&mut driver).await;
        if let Err(err) = result {
            if crate::tasks::ends_turn_as_interrupted(&err) {
                return Err(err);
            }
            let error = err.to_codex_protocol_error();
            if error.is_usage_limit() {
                // Compaction already emitted the error; notify extensions without emitting it twice.
                sess.emit_turn_error_lifecycle(ctx.as_ref(), error, err.details())
                    .await;
            }
        }
        Ok(())
    }

    /// Runs inline automatic compaction (pre-turn, mid-turn, post-turn, or model-downshift).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_inline_auto(
        sess: &Arc<Session>,
        step_context: Arc<StepContext>,
        replacement_step_context: Arc<StepContext>,
        client_session: &mut ModelClientSession,
        reason: CompactionReason,
        phase: CompactionPhase,
        candidate: Option<Box<BackgroundCompactionCandidate>>,
        fallback: CompactionFallback,
    ) -> CodexResult<bool> {
        let turn_context = &step_context.turn;
        if !sess.inline_compaction_allowed(turn_context)? {
            return Ok(false);
        }
        if matches!(phase, CompactionPhase::PreTurn)
            && crate::guardian::is_basic_session_source(&turn_context.session_source)
            && !crate::guardian::should_compact_guardian_input(sess)?
        {
            return Ok(false);
        }
        let world_state = Arc::new(
            sess.build_world_state_for_step(&replacement_step_context, /*new_window*/ true)
                .await?,
        );
        let _profile_guard = turn_context.turn_timing_state.begin_compaction();
        let _compaction_span = trace_span!(
            "codex.compaction",
            codex.turn.phase = "compaction",
            conversation.id = %sess.thread_id,
            turn.id = %turn_context.sub_id,
        );
        // The previous model can summarize, but the incoming turn decides whether to reset.
        if replacement_step_context
            .turn
            .config
            .features
            .enabled(Feature::TokenBudget)
            && !sess.inline_compaction_allowed(turn_context)?
        {
            return Ok(false);
        }

        let mut driver = SessionCompactionDriver::new(
            Arc::clone(sess),
            step_context,
            replacement_step_context,
            Some(client_session),
            world_state,
            CompactionTrigger::Auto,
            reason,
            phase,
            candidate,
            fallback,
            /*strategy_override*/ None,
        )
        .await;
        execute_foreground_lifecycle(&mut driver).await
    }

    /// Runs a Local Compaction attempt with an already-prepared world state (used by unit tests).
    #[cfg(test)]
    pub(crate) async fn run_local_with_world_state(
        sess: Arc<Session>,
        step_context: Arc<StepContext>,
        world_state: Arc<WorldState>,
    ) -> CodexResult<()> {
        let mut driver = SessionCompactionDriver::new(
            sess,
            Arc::clone(&step_context),
            step_context,
            /*client_session*/ None,
            world_state,
            CompactionTrigger::Manual,
            CompactionReason::UserRequested,
            CompactionPhase::StandaloneTurn,
            /*candidate*/ None,
            CompactionFallback::Foreground,
            Some(CompactionStrategy::Local),
        )
        .await;
        execute_foreground_lifecycle(&mut driver).await?;
        Ok(())
    }

    /// Runs a prepared token-budget reset window installation (used by tests).
    #[cfg(test)]
    pub(crate) async fn run_token_budget_reset(
        sess: Arc<Session>,
        step_context: Arc<StepContext>,
        world_state: Arc<WorldState>,
        trigger: CompactionTrigger,
    ) -> CodexResult<()> {
        let mut driver = SessionCompactionDriver::new(
            sess,
            Arc::clone(&step_context),
            step_context,
            /*client_session*/ None,
            world_state,
            trigger,
            CompactionReason::ContextLimit,
            CompactionPhase::MidTurn,
            /*candidate*/ None,
            CompactionFallback::Foreground,
            Some(CompactionStrategy::TokenBudget),
        )
        .await;
        execute_foreground_lifecycle(&mut driver).await?;
        Ok(())
    }

    /// Runs a prepared Remote V2 compaction attempt with pre-built world state (used by async compaction tests).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_remote_with_world_state(
        sess: Arc<Session>,
        step_context: Arc<StepContext>,
        replacement_step_context: Arc<StepContext>,
        client_session: Option<&mut ModelClientSession>,
        world_state: Arc<WorldState>,
        trigger: CompactionTrigger,
        reason: CompactionReason,
        phase: CompactionPhase,
        candidate: Option<Box<BackgroundCompactionCandidate>>,
        fallback: CompactionFallback,
    ) -> CodexResult<bool> {
        let mut driver = SessionCompactionDriver::new(
            sess,
            step_context,
            replacement_step_context,
            client_session,
            world_state,
            trigger,
            reason,
            phase,
            candidate,
            fallback,
            Some(CompactionStrategy::RemoteV2),
        )
        .await;
        execute_foreground_lifecycle(&mut driver).await
    }
}

impl Session {
    pub(crate) async fn run_manual_compaction(
        self: Arc<Self>,
        ctx: Arc<TurnContext>,
        cancellation_token: CancellationToken,
    ) -> CodexResult<()> {
        CompactionCoordinator::run_manual(self, ctx, cancellation_token).await
    }
}

#[cfg(test)]
#[path = "compaction_tests.rs"]
mod tests;
