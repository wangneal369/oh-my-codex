//! Both reviewers consume the same host-rendered, delivery-bound sender evidence.

use omc_history::RetainedContext;
use omc_history::RetainedSource;
use omc_history::RetainedSourceId;
use omc_history::RetainedSourceRole;
use omc_protocol::ResponseItemId;

use crate::ContextSection;
use crate::SectionContributor;
use crate::SectionError;
use crate::SectionInput;
use crate::SectionScope;

pub(crate) struct SenderUserMessagesSection;

impl SectionContributor for SenderUserMessagesSection {
    fn scope(&self) -> SectionScope {
        SectionScope::Shared
    }

    fn contribute(&self, input: &SectionInput<'_>) -> Result<Option<ContextSection>, SectionError> {
        Ok(input
            .history
            .retained_context()
            .and_then(RetainedContext::sender_user_messages)
            .map(|snapshot| {
                let text = if snapshot.text.is_empty() {
                    "Host: No sender evidence fits the configured budget. Do not infer permission from missing sender evidence.\n".to_owned()
                } else {
                    snapshot.text.clone()
                };
                // Replay restores the immutable snapshot saved for this delivery ID.
                let source = (!snapshot.text.is_empty() && !snapshot.receiver_message_id.is_empty())
                    .then(|| RetainedSource {
                        id: RetainedSourceId {
                            role: RetainedSourceRole::Sender,
                            turn_id: snapshot.receiver_turn_id.clone(),
                            message_id: snapshot.receiver_message_id.clone(),
                        },
                        revision: ResponseItemId::from_server(snapshot.receiver_message_id.clone()),
                        complete: true,
                    });
                ContextSection::SenderUserMessages { text, source }
            }))
    }
}
