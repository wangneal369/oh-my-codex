//! Local builds do not call the ChatGPT backend for audio transcription.

use codex_core::config::Config;
use codex_extension_api::ExtensionFuture;
use codex_extension_api::ThreadLifecycleContributor;
use codex_extension_api::ThreadStartInput;

pub(super) struct LocalAudioTranscripts;

impl ThreadLifecycleContributor<Config> for LocalAudioTranscripts {
    fn on_thread_start<'a>(
        &'a self,
        _input: ThreadStartInput<'a, Config>,
    ) -> ExtensionFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }
}
