use codex_protocol::turn_input::CyberAccessProgram;
use serde::Serialize;

#[derive(Clone, Serialize)]
pub struct CodexModelFallbackEvent {
    pub thread_id: String,
    pub turn_id: String,
    pub recovery_id: String,
    pub policy_version: &'static str,
    pub source_model: String,
    pub target_model: Option<String>,
    pub mode: ModelFallbackMode,
    pub requested_program: Option<CyberAccessProgram>,
    pub resolved_program: Option<CyberAccessProgram>,
    #[serde(flatten)]
    pub phase: ModelFallbackPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFallbackMode {
    Offer,
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum ModelFallbackPhase {
    Evaluated {
        skip_reason: Option<ModelFallbackSkipReason>,
    },
    RetryStarted,
    RetryFinished {
        outcome: ModelFallbackOutcome,
        duration_ms: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFallbackSkipReason {
    GateDisabled,
    UnsupportedHost,
    UnsupportedTurn,
    AccessUnknown,
    DaybreakOff,
    SourceIneligible,
    NoEligibleTarget,
    ModelLocked,
    IncompatibleSettings,
    ContextLimit,
    BudgetExhausted,
    AttemptUnsafe,
    ListenerUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFallbackOutcome {
    Answered,
    CyberRefusal,
    OtherRefusal,
    AccessDenied,
    UsageLimit,
    Cancelled,
    Failed,
    NoAnswer,
}
