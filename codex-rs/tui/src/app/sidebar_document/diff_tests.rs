#![cfg(test)]

use super::*;
use crate::app::test_support::enable_side_retention;
use crate::app::test_support::side_frame;
use crate::app::tests::make_test_app_with_channels;
use crate::app::tests::test_thread_session;
use crate::slash_command::SlashCommand;
use crate::test_support::boxed_future;
use codex_app_server_client::AppServerClient;
use codex_utils_path_uri::LegacyAppPathString;
use pretty_assertions::assert_eq;
use ratatui::layout::Size;
use tokio::sync::mpsc::UnboundedReceiver;

async fn invoke(
    app: &mut App,
    tui: &mut tui::Tui,
    server: &mut AppServerSession,
    events: &mut UnboundedReceiver<AppEvent>,
) -> Result<Uuid> {
    app.thread_ledger.current_mut().chat_widget.dispatch_command(SlashCommand::Diff);
    loop {
        let event = events.recv().await.unwrap();
        match event {
            AppEvent::OpenDiff { .. } => {
                boxed_future!(app.handle_event(tui, server, event)).await?;
            }
            AppEvent::SidebarDiffLoaded { request, .. } => return Ok(request),
            AppEvent::DiffResult { .. } => panic!("expected sidebar"),
            _ => {}
        }
    }
}


