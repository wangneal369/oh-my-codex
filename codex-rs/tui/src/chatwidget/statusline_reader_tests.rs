#![cfg(test)]
//! Exercise the MCP response envelope and the displayed footer’s refresh lifecycle.

use super::*;
use crate::app_server_session::ThreadParamsMode;
use crate::bottom_pane::StatusLineFocus;
use crate::chatwidget::tests::make_chatwidget_manual_with_sender;
use crate::chatwidget::tests::render_bottom_popup;
use omc_app_server_client::AppServerClient;
use omc_app_server_client::RequestResult;
use omc_app_server_protocol::ClientRequest;
use omc_app_server_protocol::JSONRPCErrorError;
use omc_app_server_protocol::McpResourceContent;
use omc_config::types::BuiltinStatusLine;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::buffer::Cell;
use ratatui::layout::Rect;
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;
use tokio::time::Instant;

