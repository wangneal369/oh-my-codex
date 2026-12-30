use super::*;
use codex_app_server_client::InProcessAppServerClient;
use codex_app_server_client::InProcessCommand;
use pretty_assertions::assert_eq;
use serde_json::json;

#[tokio::test]
async fn experimental_features_rpc_paginates_thread_config_and_bounds_bad_servers() {
    for scenario in ["pages", "cycle", "limit", "error", "timeout"] {
        let thread_id = ThreadId::new();
        let (client, mut commands, _events) = InProcessAppServerClient::channel(/*capacity*/ 8);
        let server = tokio::spawn(async move {
            let mut page = 0;
            while let Some(command) = commands.recv().await {
                let InProcessCommand::Request {
                    request,
                    response_tx,
                } = command
                else {
                    if let InProcessCommand::Shutdown { response_tx } = command {
                        let _ = response_tx.send(Ok(()));
                        break;
                    }
                    continue;
                };
                let req_json = serde_json::to_value(&*request).unwrap();
                assert_eq!(req_json["method"].as_str(), Some("experimentalFeature/list"));
                assert_eq!(
                    req_json.get("params"),
                    Some(&json!({
                        "cursor": if page == 0 { None } else { Some(page.to_string()) },
                        "limit": 100,
                        "threadId": thread_id.to_string(),
                        "names": null,
                        "compact": null
                    }))
                );
                page += 1;
                if scenario == "timeout" {
                    // Leave the connection open without answering discovery.
                    std::mem::forget(response_tx);
                    continue;
                }
                if scenario == "error" {
                    let _ = response_tx.send(Ok(Err(
                        codex_app_server_protocol::JSONRPCErrorError {
                            code: -32601,
                            message: "method not found".into(),
                            data: Some(json!("private wire content")),
                        },
                    )));
                    continue;
                }
                let result = json!({"data": [{
                    "name": format!("feature-{page}"), "stage": "beta", "displayName": "Server experiment",
                    "description": "Server description", "announcement": null,
                    "enabled": true, "defaultEnabled": false
                }], "nextCursor": match scenario {
                    "pages" if page == 2 => None,
                    "cycle" => Some("1".to_string()),
                    _ => Some(page.to_string()),
                }});
                let _ = response_tx.send(Ok(Ok(result)));
            }
            page
        });
        let (tx, rx) = oneshot::channel();
        fetch(
            AppServerRequestHandle::InProcess(client.request_handle()),
            Some(thread_id),
            "tui-experimental-features",
            tx,
        );
        let result = tokio::time::timeout(Duration::from_secs(/*secs*/ 10), rx)
            .await
            .unwrap()
            .unwrap();
        if scenario == "pages" {
            let features = result.unwrap();
            assert_eq!(
                features,
                ["feature-1", "feature-2"]
                    .into_iter()
                    .map(|name| ExperimentalFeature {
                        name: name.to_string(),
                        stage: codex_app_server_protocol::ExperimentalFeatureStage::Beta,
                        display_name: Some("Server experiment".to_string()),
                        description: Some("Server description".to_string()),
                        announcement: None,
                        enabled: true,
                        default_enabled: false,
                    })
                    .collect::<Vec<_>>()
            );
        } else {
            let error = result.unwrap_err();
            assert_eq!(
                error,
                match scenario {
                    "cycle" => "Experimental feature pagination repeated a cursor",
                    "limit" => "Experimental feature discovery exceeded 10 pages",
                    "error" => "Experimental feature request failed",
                    "timeout" => "Experimental feature discovery timed out",
                    _ => unreachable!(),
                }
            );
        }
        if scenario == "timeout" {
            // Reopening while the abandoned request is still unanswered cannot
            // accumulate more pending requests or forward more calls to the server.
            for _ in 0..3 {
                let (tx, rx) = oneshot::channel();
                fetch(
                    AppServerRequestHandle::InProcess(client.request_handle()),
                    Some(thread_id),
                    "tui-experimental-features",
                    tx,
                );
                assert_eq!(
                    rx.await.unwrap(),
                    Err("Experimental feature request failed".to_string())
                );
            }
        }
        client.shutdown().await.unwrap();
        assert_eq!(
            server.await.unwrap(),
            match scenario {
                "pages" | "cycle" => 2,
                "limit" => 10,
                _ => 1,
            }
        );
    }
}

#[tokio::test]
async fn experimental_feature_writes_use_server_defaults_and_refresh_configured_values() {
    for scenario in [
        "overridden",
        "write_error",
        "write_timeout",
        "readback_error",
    ] {
        let thread_id = ThreadId::new();
        let selected_file = std::env::temp_dir().join("selected.config.toml");
        let (client, mut commands, _events) = InProcessAppServerClient::channel(/*capacity*/ 8);
        let server = tokio::spawn(async move {
            let mut wrote = false;
            while let Some(command) = commands.recv().await {
                let InProcessCommand::Request {
                    request,
                    response_tx,
                } = command
                else {
                    if let InProcessCommand::Shutdown { response_tx } = command {
                        let _ = response_tx.send(Ok(()));
                        break;
                    }
                    continue;
                };
                let req_json = serde_json::to_value(&*request).unwrap();
                let method = req_json["method"].as_str().unwrap_or_default();
                let fail = (method == "config/batchWrite" && scenario == "write_error")
                    || (method == "experimentalFeature/list"
                        && wrote
                        && scenario == "readback_error");
                if fail {
                    let _ = response_tx.send(Ok(Err(
                        codex_app_server_protocol::JSONRPCErrorError {
                            code: -32600,
                            message: "rejected".into(),
                            data: Some(json!("private diagnostic")),
                        },
                    )));
                    continue;
                }
                let result = match method {
                    "experimentalFeature/list" => {
                        json!({"data": [
                            {"name": "daemon_auto_start", "stage": "beta", "displayName": null, "description": null, "announcement": null, "enabled": !wrote || scenario == "overridden", "defaultEnabled": false},
                            {"name": "default_off", "stage": "beta", "displayName": null, "description": null, "announcement": null, "enabled": !wrote || scenario == "overridden", "defaultEnabled": false},
                            {"name": "default_on", "stage": "beta", "displayName": null, "description": null, "announcement": null, "enabled": !wrote, "defaultEnabled": true},
                            {"name": "new_server_feature", "stage": "beta", "displayName": null, "description": null, "announcement": null, "enabled": wrote, "defaultEnabled": false}
                        ], "nextCursor": null})
                    }
                    "config/batchWrite" => {
                        assert_eq!(
                            req_json.get("params"),
                            Some(&json!({
                                "edits": [
                                    {"keyPath": "features.\"daemon_auto_start\"", "value": false, "mergeStrategy": "replace"},
                                    {"keyPath": "features.\"default_off\"", "value": null, "mergeStrategy": "replace"},
                                    {"keyPath": "features.\"default_on\"", "value": false, "mergeStrategy": "replace"},
                                    {"keyPath": "features.\"new_server_feature\"", "value": true, "mergeStrategy": "replace"}
                                ], "filePath": null, "expectedVersion": null, "reloadUserConfig": true
                            }))
                        );
                        wrote = true;
                        if scenario == "write_timeout" {
                            tokio::time::pause();
                            std::mem::forget(response_tx);
                            continue;
                        }
                        json!({"status": "ok", "version": "v2", "filePath": selected_file, "overriddenMetadata": null})
                    }
                    other => panic!("unexpected RPC: {other}"),
                };
                let _ = response_tx.send(Ok(Ok(result)));
            }
        });
        let handle = AppServerRequestHandle::InProcess(client.request_handle());
        let result = write(
            handle,
            thread_id,
            vec![
                ("daemon_auto_start".to_string(), false),
                ("default_off".to_string(), false),
                ("default_on".to_string(), false),
                ("new_server_feature".to_string(), true),
            ],
        )
        .await;
        if scenario == "write_timeout" {
            tokio::time::resume();
        }
        match scenario {
            "overridden" => assert!(result.unwrap().warning.is_some()),
            scenario => {
                let error = result.unwrap_err();
                assert!(error.contains(match scenario {
                    "readback_error" => "saved, but configured values could not be refreshed",
                    "write_timeout" => "write may still finish",
                    _ => "Failed to save experimental features.",
                }));
            }
        }
        let _ = client.shutdown().await;
        server.await.unwrap();
    }
}
