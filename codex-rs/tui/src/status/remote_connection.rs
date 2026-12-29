//! Formats connection metadata and notices, preserving unavailable server versions as absent.

use crate::AppServerTarget;
use crate::update_versions::ServerVersionNoticeKind;
use sha2::Digest;
use sha2::Sha256;
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteConnectionStatus {
    pub(crate) address: String,
    pub(crate) version: Option<String>,
    pub(crate) is_local_daemon: bool,
    pub(crate) is_managed_daemon: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServerVersionNotice {
    pub(crate) message: String,
    pub(crate) offer_update: bool,
}

pub(crate) fn remote_connection_status_value(
    app_server_target: &AppServerTarget,
    server_version: Option<&str>,
) -> Option<RemoteConnectionStatus> {
    let address = match app_server_target {
        AppServerTarget::Embedded => return None,
        AppServerTarget::Cloud => "Cloud".to_string(),
    };
    let version = server_version.map(|version| format!("v{version}"));
    Some(RemoteConnectionStatus {
        address,
        version,
        is_local_daemon: false,
        is_managed_daemon: false,
    })
}

pub(crate) fn server_version_notice(client: &str, server: Option<&str>) -> Option<String> {
    let server = server?;
    let comparison = match crate::update_versions::server_version_notice_kind(client, server)? {
        ServerVersionNoticeKind::Older => "older than",
        ServerVersionNoticeKind::Different => "different from",
    };
    Some(format!(
        "A background Codex service is running v{server}, {comparison} your Codex CLI v{client}."
    ))
}

pub(crate) fn server_version_notice_for_tui(
    settings: &codex_config::types::Tui,
    client: &str,
    server: Option<&str>,
) -> Option<String> {
    if settings.show_server_version_notice {
        server_version_notice(client, server)
    } else {
        None
    }
}

fn hash_identity_part(hasher: &mut Sha256, tag: &[u8], value: &[u8]) {
    hasher.update(tag);
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
}

pub(crate) fn server_version_notice_key(
    _target: &AppServerTarget,
    server_home: Option<&str>,
    client: &str,
    server: Option<&str>,
) -> Option<String> {
    let server = server?;
    server_version_notice(client, Some(server))?;
    let mut hasher = Sha256::new();
    if let Some(server_home) = server_home {
        hash_identity_part(&mut hasher, b"server-home:", server_home.as_bytes());
    }
    hash_identity_part(&mut hasher, b"embedded:", b"");
    Some(format!("{:x}:{client}-{server}", hasher.finalize()))
}

pub(crate) fn pending_server_version_notice(
    settings: &codex_config::types::Tui,
    target: &AppServerTarget,
    _daemon_updates_allowed: bool,
    server_home: Option<&str>,
    client: &str,
    server: Option<&str>,
    last_shown: Option<&str>,
) -> Option<(ServerVersionNotice, String)> {
    let message = server_version_notice_for_tui(settings, client, server)?;
    let notice = ServerVersionNotice {
        message,
        offer_update: false,
    };
    let key = server_version_notice_key(target, server_home, client, server)?;
    (last_shown != Some(key.as_str())).then_some((notice, key))
}

#[allow(dead_code)]
pub(crate) fn sanitized_websocket_url(raw: &str) -> Option<Url> {
    let mut url = Url::parse(raw).ok()?;
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}
