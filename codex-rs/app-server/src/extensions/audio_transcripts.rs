//! Local builds do not call the ChatGPT backend for audio transcription.

use omc_core::config::Config;
use omc_extension_api::ExtensionFuture;
use omc_extension_api::ThreadLifecycleContributor;
use omc_extension_api::ThreadStartInput;

pub(super) struct LocalAudioTranscripts;

impl ThreadLifecycleContributor<Config> for LocalAudioTranscripts {
    fn on_thread_start<'a>(
        &'a self,
        _input: ThreadStartInput<'a, Config>,
    ) -> ExtensionFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }
}
