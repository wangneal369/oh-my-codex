#![cfg(test)]

use super::ProviderId;
use super::StatuslineProvider;
use serde_json::Value;
use serde_json::json;

pub(crate) fn row(name: &str, tools: Vec<Value>) -> Value {
    let tools = tools
        .into_iter()
        .map(|tool| (tool["name"].as_str().unwrap().to_owned(), tool))
        .collect::<serde_json::Map<_, _>>();
    json!({"name":name,"runtimeStatus":"connected","httpOrigin":null,"tools":tools,"authStatus":"unsupported","resources":[],"resourceTemplates":[]})
}

pub(crate) fn advertised(server: &str, tool: &str, uri: &str) -> StatuslineProvider {
    StatuslineProvider {
        id: ProviderId {
            server: server.into(),
            tool: tool.into(),
        },
        title: "Calendar".into(),
        uri: uri.into(),
        plugin_id: None,
        plugin_label: None,
    }
}
