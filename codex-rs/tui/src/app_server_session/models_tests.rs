#![cfg(test)]

use super::*;

#[test]
fn only_hosts_with_scoped_discovery_can_verify_a_custom_provider() {
    for version in [None, Some("unknown"), Some("0.168.0")] {
        assert!(!supports_model_provider_selector(version));
    }
    assert!(supports_model_provider_selector(Some("0.169.0")));
}


