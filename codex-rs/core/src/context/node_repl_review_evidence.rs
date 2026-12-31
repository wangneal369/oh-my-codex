//! Chooses REPL evidence capture mode from the model that issued the action.
//! The reviewer extension owns the bounded store and immutable snapshots.

use omc_features::Feature;
use omc_features::Features;
pub(crate) use omc_guardian_context::NodeReplReviewEvidenceMode;
pub use omc_guardian_reviewer::NodeReplReviewEvidence;
use omc_protocol::openai_models::ModelInfo;

pub(crate) fn node_repl_review_evidence_mode(
    features: &Features,
    model: &ModelInfo,
) -> NodeReplReviewEvidenceMode {
    if model.computer_use_review_required()
        || features.enabled(Feature::GuardianEnhancedNodeReplTranscripts)
            && features.enabled(Feature::GuardianNodeReplTranscriptImages)
    {
        NodeReplReviewEvidenceMode::Multimodal
    } else if features.enabled(Feature::GuardianEnhancedNodeReplTranscripts) {
        NodeReplReviewEvidenceMode::TextOnly
    } else {
        NodeReplReviewEvidenceMode::Disabled
    }
}
