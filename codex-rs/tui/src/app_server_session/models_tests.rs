#![cfg(test)]
//! Keep Cloud discovery deferred and preserve typed model-list behavior on other targets.

use super::*;
use crate::backend_id::BackendId;
use assert_matches::assert_matches;
use codex_app_server_client::AppServerClient;
use codex_app_server_protocol::JSONRPCErrorError;
use pretty_assertions::assert_eq;
use serde_json::json;






#[test]
fn only_hosts_with_scoped_discovery_can_verify_a_custom_provider() {
    for version in [None, Some("unknown"), Some("0.168.0")] {
        assert!(!supports_model_provider_selector(version));
    }
    assert!(supports_model_provider_selector(Some("0.169.0")));
}


