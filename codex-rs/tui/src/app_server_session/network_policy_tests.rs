#![cfg(test)]

use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;


#[test]
fn missing_application_rules_do_not_grant_access() {
    let network = NetworkPolicy::new(/*rules*/ None);
    assert_eq!(network.destinations(json!({"requirements": {}})), None);
    assert_eq!(
        network.destinations(json!({"requirements": {"application": null}})),
        Some(DestinationPolicy::Unrestricted)
    );
}
