//! Failure labels for rollout compression. Only static stages and bounded I/O kinds
//! are retained; error messages, paths, and rollout contents are never exported.

use std::io;

use super::RolloutCompressionTrigger;

#[allow(dead_code)]
pub(super) enum FailureMetric {
    File(RolloutCompressionTrigger),
    Materialize,
    Run(RolloutCompressionTrigger),
    Scan(RolloutCompressionTrigger),
    TempCleanup(RolloutCompressionTrigger),
}

impl FailureMetric {
    pub(super) fn record(self, _stage: &'static str, _error: &io::Error) {}
}

pub(super) fn error_kind(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "not_found",
        io::ErrorKind::PermissionDenied => "permission_denied",
        io::ErrorKind::AlreadyExists => "already_exists",
        io::ErrorKind::InvalidInput => "invalid_input",
        io::ErrorKind::InvalidData => "invalid_data",
        io::ErrorKind::TimedOut => "timed_out",
        io::ErrorKind::WriteZero => "write_zero",
        io::ErrorKind::Interrupted => "interrupted",
        io::ErrorKind::Unsupported => "unsupported",
        io::ErrorKind::UnexpectedEof => "unexpected_eof",
        io::ErrorKind::StorageFull => "storage_full",
        io::ErrorKind::ReadOnlyFilesystem => "read_only_filesystem",
        io::ErrorKind::NotADirectory => "not_a_directory",
        io::ErrorKind::IsADirectory => "is_a_directory",
        _ => "other",
    }
}
