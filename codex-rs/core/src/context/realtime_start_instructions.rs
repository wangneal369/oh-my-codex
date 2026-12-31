use super::ContextualUserFragment;
use omc_prompts::START_INSTRUCTIONS;
use omc_protocol::models::ContentItem;
use omc_protocol::models::ContentItemKind;
use omc_protocol::models::input_text;
use omc_protocol::protocol::REALTIME_CONVERSATION_CLOSE_TAG;
use omc_protocol::protocol::REALTIME_CONVERSATION_OPEN_TAG;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RealtimeStartInstructions;

impl ContextualUserFragment for RealtimeStartInstructions {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("realtime_conversation.start_instructions".to_string())
    }

    fn role(&self) -> &'static str {
        "developer"
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        (
            REALTIME_CONVERSATION_OPEN_TAG,
            REALTIME_CONVERSATION_CLOSE_TAG,
        )
    }

    fn body(&self) -> ContentItem {
        input_text(format!("\n{}\n", START_INSTRUCTIONS.trim()))
    }
}
