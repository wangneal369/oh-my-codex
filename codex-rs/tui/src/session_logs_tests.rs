#![cfg(test)]

use super::*;
use pretty_assertions::assert_eq;
use tracing_subscriber::layer::SubscriberExt;

#[test]
fn file_logs_filter_events_and_spans() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (files, mut guard) = start(root.path().to_owned());
    let subscriber = tracing_subscriber::registry().with(files);
    tracing::subscriber::with_default(subscriber, || {
        tracing::debug!(target: "codex_tui::streaming::controller", "shared");
        tracing::trace!(target: "codex_tui::markdown_stream", "raw response");
        tracing::debug!(target: "codex_tui::chatwidget::protocol_requests", "raw diff");
        tracing::warn!(target: "codex_mcp::rmcp_client", "server error");
        tracing::warn!(target: "codex_tui_other", "unrelated crate");
        let server = tracing::info_span!(target: "codex_core", "server", body = "provider body");
        let _server = server.enter();
        let span = tracing::trace_span!(target: "codex_tui::streaming::controller", "private", data = "hidden");
        let _entered = span.enter();
        let shared = tracing::info_span!("request", client = tracing::field::Empty);
        shared.record("client", "test-client");
        shared.in_scope(|| tracing::info!("child event"));
    });
    drop(guard.sender.take());
    guard.finished.recv().unwrap();
    let file = root.path().join("tui").read_dir()?.next().unwrap()?;
    let disk = std::fs::read_to_string(file.path())?;
    assert_eq!(disk.matches("test-client").count(), 1);
    assert!(disk.contains("shared"), "{disk}");
    assert!(disk.contains("raw response"), "{disk}");
    assert!(disk.contains("raw diff"), "{disk}");
    assert!(disk.contains("child event"), "{disk}");
    for private in ["server error", "unrelated crate", "provider body", "hidden"] {
        assert!(!disk.contains(private), "{disk}");
    }
    Ok(())
}
