//! Fast in-process behavioral tests for the compaction coordinator lifecycle & downgrade seam.

use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use omc_analytics::CompactionImplementation;
use omc_analytics::CompactionPhase;
use omc_analytics::CompactionStatus;
use omc_protocol::error::CodexErr;
use omc_protocol::error::Result as CodexResult;
use omc_protocol::items::ContextCompactionItem;
use omc_protocol::items::TurnItem;
use pretty_assertions::assert_eq;

use super::CompactionDriver;
use super::CompactionStrategy;
use super::DriverFuture;
use super::RemoteAttemptOutcome;
use super::RemoteAttemptReport;
use super::execute_foreground_lifecycle;
use crate::compact::CompactionAnalyticsDetails;
use crate::hook_runtime::PostCompactHookOutcome;
use crate::hook_runtime::PreCompactHookOutcome;

struct FakeCompactionDriver {
    initial_strategy: CompactionStrategy,
    downgraded: AtomicBool,
    has_candidate: bool,
    defer_item_start: bool,
    phase: CompactionPhase,
    pre_hook_stopped: bool,
    post_hook_stopped: bool,
    next_remote_outcome: Option<RemoteAttemptOutcome>,
    next_local_result: CodexResult<()>,

    pre_hooks: usize,
    post_hooks: usize,
    items_started: Vec<String>,
    items_completed: Vec<String>,
    token_budget_installs: usize,
    remote_attempts: usize,
    local_attempts: usize,
    local_reused_started_item: bool,
    metrics: Vec<&'static str>,
    analytics: Vec<(CompactionImplementation, CompactionStatus)>,
    reported_errors: Vec<Option<&'static str>>,
}

impl FakeCompactionDriver {
    fn new(strategy: CompactionStrategy) -> Self {
        Self {
            initial_strategy: strategy,
            downgraded: AtomicBool::new(false),
            has_candidate: false,
            defer_item_start: false,
            phase: CompactionPhase::StandaloneTurn,
            pre_hook_stopped: false,
            post_hook_stopped: false,
            next_remote_outcome: Some(RemoteAttemptOutcome::Completed {
                installed: true,
                interrupted: false,
            }),
            next_local_result: Ok(()),
            pre_hooks: 0,
            post_hooks: 0,
            items_started: Vec::new(),
            items_completed: Vec::new(),
            token_budget_installs: 0,
            remote_attempts: 0,
            local_attempts: 0,
            local_reused_started_item: false,
            metrics: Vec::new(),
            analytics: Vec::new(),
            reported_errors: Vec::new(),
        }
    }
}

impl CompactionDriver for FakeCompactionDriver {
    fn select_strategy(&self) -> CompactionStrategy {
        if self.initial_strategy == CompactionStrategy::RemoteV2
            && self.downgraded.load(Ordering::Acquire)
        {
            CompactionStrategy::Local
        } else {
            self.initial_strategy
        }
    }

    fn has_candidate(&self) -> bool {
        self.has_candidate
    }

    fn defer_item_start(&self) -> bool {
        self.defer_item_start
    }

    fn phase(&self) -> CompactionPhase {
        self.phase
    }

    fn emit_metric(&self, implementation: &'static str) {
        let _ = implementation;
    }

    fn mark_remote_v2_unsupported(&self) {
        self.downgraded.store(true, Ordering::Release);
    }

    fn run_pre_hooks(&mut self) -> DriverFuture<'_, PreCompactHookOutcome> {
        self.pre_hooks += 1;
        let stopped = self.pre_hook_stopped;
        Box::pin(async move {
            if stopped {
                PreCompactHookOutcome::Stopped
            } else {
                PreCompactHookOutcome::Continue
            }
        })
    }

    fn run_post_hooks(&mut self) -> DriverFuture<'_, PostCompactHookOutcome> {
        self.post_hooks += 1;
        let stopped = self.post_hook_stopped;
        Box::pin(async move {
            if stopped {
                PostCompactHookOutcome::Stopped
            } else {
                PostCompactHookOutcome::Continue
            }
        })
    }

    fn start_compaction_item(&mut self) -> DriverFuture<'_, TurnItem> {
        let id = format!("compact-{}", self.items_started.len() + 1);
        self.items_started.push(id.clone());
        Box::pin(async move { TurnItem::ContextCompaction(ContextCompactionItem { id }) })
    }

    fn complete_compaction_item(&mut self, item: TurnItem) -> DriverFuture<'_, ()> {
        self.items_completed.push(item.id().to_string());
        Box::pin(async {})
    }

    fn install_token_budget_window<'a>(&'a mut self, _item: &'a TurnItem) -> DriverFuture<'a, ()> {
        self.token_budget_installs += 1;
        Box::pin(async {})
    }

    fn attempt_remote_v2<'a>(
        &'a mut self,
        started_item: Option<&'a TurnItem>,
    ) -> DriverFuture<'a, RemoteAttemptReport> {
        self.remote_attempts += 1;
        self.metrics.push("remote_v2");
        let outcome = self
            .next_remote_outcome
            .take()
            .expect("configured remote outcome");
        if let RemoteAttemptOutcome::Completed {
            installed: true,
            interrupted: false,
        } = outcome
            && let Some(item) = started_item
        {
            self.items_completed.push(item.id().to_string());
        }
        Box::pin(async move {
            RemoteAttemptReport {
                outcome,
                analytics_details: CompactionAnalyticsDetails::default(),
            }
        })
    }

    fn attempt_local(
        &mut self,
        started_item: Option<TurnItem>,
    ) -> DriverFuture<'_, CodexResult<()>> {
        self.local_attempts += 1;
        self.metrics.push("local");
        self.local_reused_started_item = started_item.is_some();
        let item_id = match started_item {
            Some(item) => item.id().to_string(),
            None => {
                let id = format!("compact-{}", self.items_started.len() + 1);
                self.items_started.push(id.clone());
                id
            }
        };
        let result = std::mem::replace(&mut self.next_local_result, Ok(()));
        if result.is_ok() {
            self.items_completed.push(item_id);
        }
        Box::pin(async move { result })
    }

    fn record_analytics<'a>(
        &'a mut self,
        implementation: CompactionImplementation,
        status: CompactionStatus,
        _error: Option<&'a CodexErr>,
        _details: CompactionAnalyticsDetails,
    ) -> DriverFuture<'a, ()> {
        self.analytics.push((implementation, status));
        Box::pin(async {})
    }

    fn finish_compaction(&mut self, result: CodexResult<bool>) -> CodexResult<bool> {
        result
    }

    fn report_terminal_error<'a>(
        &'a mut self,
        _error: &'a CodexErr,
        message_prefix: Option<&'static str>,
    ) -> DriverFuture<'a, ()> {
        self.reported_errors.push(message_prefix);
        Box::pin(async {})
    }
}

#[tokio::test]
async fn remote_v2_downgrade_runs_pre_hooks_and_compaction_item_once_then_caches_local() {
    let mut driver = FakeCompactionDriver::new(CompactionStrategy::RemoteV2);
    driver.next_remote_outcome = Some(RemoteAttemptOutcome::UnsupportedFallback(
        CodexErr::InvalidRequest("compaction_trigger unsupported".to_string()),
    ));

    let installed = execute_foreground_lifecycle(&mut driver)
        .await
        .expect("downgrade to local succeeds");

    assert!(installed);
    assert!(driver.downgraded.load(Ordering::Acquire));
    assert_eq!(driver.pre_hooks, 1, "pre-compact hooks must not fire twice");
    assert_eq!(driver.post_hooks, 1, "post-compact hooks must fire once");
    assert_eq!(
        driver.items_started,
        vec!["compact-1"],
        "compaction item must start only once across downgrade"
    );
    assert_eq!(
        driver.items_completed,
        vec!["compact-1"],
        "the same compaction item must complete once after local fallback"
    );
    assert!(driver.local_reused_started_item);
    assert_eq!(driver.remote_attempts, 1);
    assert_eq!(driver.local_attempts, 1);
    assert!(driver.reported_errors.is_empty());

    // Subsequent compaction in the same session skips Remote V2 entirely.
    let second = execute_foreground_lifecycle(&mut driver)
        .await
        .expect("cached local compaction succeeds");
    assert!(second);
    assert_eq!(driver.remote_attempts, 1);
    assert_eq!(driver.local_attempts, 2);
    assert_eq!(driver.pre_hooks, 2);
    assert_eq!(driver.post_hooks, 2);
}

#[tokio::test]
async fn token_budget_compaction_runs_single_hook_and_item_envelope() {
    let mut driver = FakeCompactionDriver::new(CompactionStrategy::TokenBudget);
    let installed = execute_foreground_lifecycle(&mut driver)
        .await
        .expect("token budget succeeds");
    assert!(installed);
    assert_eq!(driver.pre_hooks, 1);
    assert_eq!(driver.post_hooks, 1);
    assert_eq!(driver.token_budget_installs, 1);
    assert_eq!(driver.items_started, vec!["compact-1"]);
    assert_eq!(driver.items_completed, vec!["compact-1"]);
    assert_eq!(driver.remote_attempts, 0);
    assert_eq!(driver.local_attempts, 0);
}

#[tokio::test]
async fn pre_hook_stop_aborts_before_starting_item_or_strategy() {
    let mut driver = FakeCompactionDriver::new(CompactionStrategy::RemoteV2);
    driver.pre_hook_stopped = true;

    let err = execute_foreground_lifecycle(&mut driver)
        .await
        .expect_err("stopped pre-hook aborts");
    assert!(matches!(
        err.details(),
        omc_protocol::error::CodexErrorDetails::TurnAborted
    ));
    assert_eq!(driver.pre_hooks, 1);
    assert_eq!(driver.post_hooks, 0);
    assert!(driver.items_started.is_empty());
    assert_eq!(driver.remote_attempts, 0);
    assert_eq!(driver.local_attempts, 0);
}

#[tokio::test]
async fn non_downgrade_remote_error_reports_remote_prefix_and_does_not_downgrade() {
    let mut driver = FakeCompactionDriver::new(CompactionStrategy::RemoteV2);
    driver.next_remote_outcome = Some(RemoteAttemptOutcome::Failed {
        error: CodexErr::Stream("upstream reset".to_string()),
        interrupted: false,
    });

    let err = execute_foreground_lifecycle(&mut driver)
        .await
        .expect_err("stream error propagates");
    assert!(err.to_string().contains("upstream reset"));
    assert!(!driver.downgraded.load(Ordering::Acquire));
    assert_eq!(driver.local_attempts, 0);
    assert_eq!(
        driver.reported_errors,
        vec![Some("Error running remote compact task")]
    );
}
