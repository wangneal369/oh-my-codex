//! Usage warnings appear above the fullscreen composer when no interaction takes priority.

use super::*;
use crate::terminal_hyperlinks::HyperlinkLine;

impl App {
    pub(super) fn composer_hint(&self, width: u16) -> Option<HyperlinkLine> {
        if !self.thread_ledger.current().chat_widget.no_modal_or_popup_active()
            || !self.thread_ledger.current().transcript_view.is_following()
            || self.thread_ledger.current().transcript_view.has_active_interaction()
            || self.thread_ledger.current().backtrack.primed
            || self.thread_ledger.current().backtrack.overlay_preview_active
        {
            return None;
        }
        let width = width.checked_sub(/*rhs*/ 2)?;
        if width == 0 {
            return None;
        }
        self.thread_ledger.current().chat_widget.usage_notice(width).map(HyperlinkLine::new)
    }
}

#[cfg(test)]
#[path = "composer_hints_tests.rs"]
mod tests;
