//! No-op migration telemetry guard retained for migration call sites.

use super::RolloutMigrationOptions;
use super::RolloutMigrationReport;
use crate::ThreadStoreResult;

#[derive(Clone, Copy)]
pub(super) enum RolloutMigrationTrigger {
    Manual,
    Startup,
}

pub(super) struct RolloutMigrationTelemetry;

impl RolloutMigrationTelemetry {
    pub(super) fn new(_trigger: RolloutMigrationTrigger, _options: &RolloutMigrationOptions) -> Self {
        Self
    }

    pub(super) fn finish(&self, _result: &ThreadStoreResult<RolloutMigrationReport>) {}
}
