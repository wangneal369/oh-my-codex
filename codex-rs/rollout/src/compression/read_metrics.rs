//! No-op rollout reader observation guard retained for compression call sites.

use std::io;
use std::time::Duration;

#[allow(dead_code)]
pub(super) struct ReadMetrics {
    pub(super) format: &'static str,
    pub(super) reached_eof: bool,
    pub(super) duration: Duration,
    pub(super) read_any_line: bool,
}

#[allow(dead_code)]
pub(super) enum ReadFailureSource {
    Stream,
    ReaderBusy,
    TaskJoin,
}

impl Default for ReadMetrics {
    fn default() -> Self {
        Self {
            format: "unknown",
            reached_eof: false,
            duration: Duration::ZERO,
            read_any_line: false,
        }
    }
}

impl ReadMetrics {
    pub(super) fn failed(
        &mut self,
        _stage: &'static str,
        _source: ReadFailureSource,
        _error: &io::Error,
    ) {
    }
}
