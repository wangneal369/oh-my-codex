//! Voice settings require the removed ChatGPT backend API.

use super::*;
use codex_app_server_protocol::AccountVoiceSettingsReadParams;
use codex_app_server_protocol::AccountVoiceSettingsWriteParams;

impl AccountRequestProcessor {
    pub(crate) async fn read_voice_settings(
        &self,
        _params: Option<AccountVoiceSettingsReadParams>,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request(
            "voice settings are unavailable in this local build",
        ))
    }

    pub(crate) async fn write_voice_settings(
        &self,
        _params: AccountVoiceSettingsWriteParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request(
            "voice settings are unavailable in this local build",
        ))
    }
}
