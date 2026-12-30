//! Local builds do not call the ChatGPT backend for organization messages.
use super::*;
use codex_app_server_protocol::DismissOrganizationMessageParams;
use codex_app_server_protocol::DismissOrganizationMessageResponse;
use codex_core::path_utils::write_atomically;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io;
use std::path::Path;

impl AccountRequestProcessor {
    pub(super) async fn get_gateway_organization_messages(
        &self,
    ) -> Result<Option<GetWorkspaceMessagesResponse>, JSONRPCErrorError> {
        Ok(None)
    }

    pub(crate) async fn dismiss_organization_message(
        &self,
        params: DismissOrganizationMessageParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        dismiss(
            self.config_manager.codex_home(),
            &params.scope_id,
            &params.message_id,
        )
        .map_err(|error| internal_error(error.to_string()))?;
        Ok(Some(DismissOrganizationMessageResponse {}.into()))
    }
}

const STATE_FILE: &str = "organization-message-dismissals.json";

#[derive(Serialize, Deserialize)]
struct Dismissal {
    message_id: String,
}

fn dismiss(codex_home: &Path, scope_id: &str, message_id: &str) -> io::Result<()> {
    std::fs::create_dir_all(codex_home)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(codex_home.join("organization-message-dismissals.lock"))?;
    lock.try_lock()
        .map_err(|_| io::Error::other("Another Codex window is saving dismissal. Try again."))?;
    let mut saved = read_dismissals(codex_home)?;
    saved.insert(
        scope_id.to_owned(),
        Dismissal {
            message_id: message_id.to_owned(),
        },
    );
    write_atomically(
        &codex_home.join(STATE_FILE),
        &serde_json::to_string(&saved)?,
    )
}

fn read_dismissals(codex_home: &Path) -> io::Result<BTreeMap<String, Dismissal>> {
    match std::fs::read(codex_home.join(STATE_FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}
