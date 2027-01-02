//! Report the frozen critical path over the same interval as the turn profile.

use super::TurnProfileState;
use super::duration_to_u64_ms;
use omc_utils_critical_path::CriticalPath;
use serde::Serialize;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IncompleteReason {
    CodeModeUnsupported,
    UnsupportedOperation,
    MissingTurnStart,
    UnattributedReview,
    UnattributedUserWait,
    ForcedTeardown,
    Unclassified,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) enum TurnCriticalPath {
    #[default]
    Disabled,
    Incomplete(Vec<IncompleteReason>),
    Complete(TurnCriticalPathDurations),
}

impl TurnCriticalPath {
    pub(crate) fn status(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Incomplete(_) => "incomplete",
            Self::Complete(_) => "complete",
        }
    }

    pub(crate) fn durations(&self) -> Option<&TurnCriticalPathDurations> {
        match self {
            Self::Complete(durations) => Some(durations),
            Self::Disabled | Self::Incomplete(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct TurnCriticalPathDurations {
    pub(crate) duration_ms: u64,
    pub(crate) inference_ms: u64,
    pub(crate) sampling_ms: u64,
    pub(crate) sampling_engine_ttft_ms: Option<u64>,
    pub(crate) sampling_engine_generation_ms: Option<u64>,
    pub(crate) compaction_ms: u64,
    pub(crate) auto_review_ms: u64,
    pub(crate) auto_review_overhead_ms: Option<u64>,
    pub(crate) user_wait_ms: u64,
    pub(crate) tools_ms: u64,
    pub(crate) overhead_ms: u64,
    pub(crate) unknown_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TurnProfile {
    pub(crate) critical_path: TurnCriticalPath,
    pub(crate) before_first_sampling_ms: u64,
    pub(crate) sampling_ms: u64,
    pub(crate) compaction_ms: u64,
    pub(crate) between_sampling_overhead_ms: u64,
    pub(crate) tool_blocking_ms: u64,
    pub(crate) after_last_sampling_ms: u64,
    pub(crate) sampling_request_count: u32,
    pub(crate) sampling_retry_count: u32,
    pub(crate) tools_change_count: u32,
}

pub(super) fn critical_path(
    state: &TurnProfileState,
    path: Option<&CriticalPath>,
    end: Instant,
) -> TurnCriticalPath {
    if !state.capture_enabled {
        return TurnCriticalPath::Disabled;
    }
    let (Some(path), Some(start)) = (path, state.started_at) else {
        let mut reasons = state.incomplete_reasons.clone();
        if state.started_at.is_none() && !reasons.contains(&IncompleteReason::MissingTurnStart) {
            reasons.push(IncompleteReason::MissingTurnStart);
        }
        if reasons.is_empty() {
            reasons.push(IncompleteReason::Unclassified);
        }
        return TurnCriticalPath::Incomplete(reasons);
    };
    let totals = path.durations(start, end);
    TurnCriticalPath::Complete(TurnCriticalPathDurations {
        duration_ms: duration_to_u64_ms(end.saturating_duration_since(start)),
        inference_ms: duration_to_u64_ms(totals.sampling.saturating_add(totals.compaction)),
        sampling_ms: duration_to_u64_ms(totals.sampling),
        sampling_engine_ttft_ms: totals
            .sampling_engine
            .map(|timing| duration_to_u64_ms(timing.ttft)),
        sampling_engine_generation_ms: totals
            .sampling_engine
            .map(|timing| duration_to_u64_ms(timing.generation)),
        compaction_ms: duration_to_u64_ms(totals.compaction),
        auto_review_ms: duration_to_u64_ms(totals.auto_review),
        auto_review_overhead_ms: totals.auto_review_overhead.map(duration_to_u64_ms),
        user_wait_ms: duration_to_u64_ms(totals.user_wait),
        tools_ms: duration_to_u64_ms(totals.tools),
        overhead_ms: duration_to_u64_ms(totals.overhead),
        unknown_ms: duration_to_u64_ms(totals.unknown),
    })
}
