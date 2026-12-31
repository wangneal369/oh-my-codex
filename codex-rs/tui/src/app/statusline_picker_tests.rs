#![cfg(test)]
//! Verify focus during discovery and the handoff from a saved selection to the reader.

use super::*;
use crate::app::tests::make_test_app_with_channels;
use crate::app::tests::test_thread_session;
use crate::app_server_session::ThreadParamsMode;
use crate::chatwidget::tests::render_bottom_popup;
use crate::statusline_provider::test_support::advertised;
use crate::tui::test_support::make_test_tui;
use codex_app_server_client::AppServerClient;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc;







