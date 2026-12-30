//! Account analytics require the removed ChatGPT backend API.

use crate::keymap::ListKeymap;
use crate::tui;
use crate::tui::FrameRequester;
use crate::tui::TuiEvent;
use codex_app_server_client::AppServerRequestHandle;
use codex_protocol::openai_models::ModelPreset;

/// Selects the aggregation represented by the token activity chart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokenActivityView {
    Daily,
    Weekly,
    Cumulative,
}

impl TokenActivityView {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "day" | "daily" => Some(Self::Daily),
            "week" | "weekly" => Some(Self::Weekly),
            "cumulative" => Some(Self::Cumulative),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
            Self::Cumulative => "Cumulative",
        }
    }
}

pub(crate) fn member_usage_hidden() -> bool {
    true
}

pub(crate) struct AnalyticsView {
    pub(crate) keymap: ListKeymap,
    pub(crate) is_done: bool,
}

impl AnalyticsView {
    pub(crate) fn new(keymap: ListKeymap) -> Self {
        Self {
            keymap,
            is_done: true,
        }
    }

    pub(crate) fn open(
        &mut self,
        _handle: AppServerRequestHandle,
        _frame: FrameRequester,
        _models: Vec<ModelPreset>,
        _http: codex_http_client::HttpClientFactory,
    ) {
        self.is_done = true;
    }

    pub(crate) fn refresh(&mut self) {}

    pub(crate) fn select_summary(&mut self, _view: TokenActivityView) {}

    pub(crate) fn cancel_loads(&mut self) {}

    pub(crate) fn handle_event(
        &mut self,
        _tui: &mut tui::Tui,
        _event: TuiEvent,
    ) -> std::io::Result<()> {
        self.is_done = true;
        Ok(())
    }
}
