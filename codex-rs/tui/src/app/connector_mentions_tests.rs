use super::*;
use codex_app_server_protocol::AppsListParams;
use pretty_assertions::assert_eq;
use serde_json::json;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MockResponses {
    FirstBatchFails,
    Unsupported,
}

async fn load_mock_mentions(responses: MockResponses) -> Result<(ConnectorsSnapshot, Vec<usize>)> {
    let (client, mut commands, _events) =
        codex_app_server_client::InProcessAppServerClient::channel(/*capacity*/ 8);
    let server = tokio::spawn(async move {
        let mut read_batches = Vec::new();

        while let Some(command) = commands.recv().await {
            let codex_app_server_client::InProcessCommand::Request {
                request,
                response_tx,
            } = command
            else {
                if let codex_app_server_client::InProcessCommand::Shutdown { response_tx } = command
                {
                    let _ = response_tx.send(Ok(()));
                    break;
                }
                continue;
            };
            let req_json = serde_json::to_value(&*request)?;
            let method = req_json["method"].as_str().unwrap_or_default();
            let params = req_json.get("params").cloned();
            let response = match method {
                "app/installed" => {
                    assert_eq!(
                        params,
                        Some(json!({ "threadId": "thread-1", "forceRefresh": true }))
                    );
                    if responses == MockResponses::Unsupported {
                        let message = "Invalid request: unknown variant `app/installed`";
                        Err(codex_app_server_protocol::JSONRPCErrorError {
                            code: -32600,
                            message: message.to_string(),
                            data: None,
                        })
                    } else {
                        let mut apps = (0..103)
                            .map(|index| json!({
                                "id": format!("app-{index:03}"),
                                "runtimeName": (index != 102).then(|| format!("Runtime {index:03}")),
                                "enabled": true,
                                "callable": true,
                            }))
                            .collect::<Vec<_>>();
                        apps.extend([
                            json!({ "id": "disabled", "enabled": false, "callable": false }),
                            json!({ "id": "no-visible-tools", "enabled": true, "callable": false }),
                        ]);
                        Ok(json!({ "apps": apps }))
                    }
                }
                "app/list" => {
                    let params = serde_json::from_value::<AppsListParams>(
                        params.expect("app/list params"),
                    )?;
                    assert_eq!(
                        (params.thread_id.as_deref(), params.force_refetch),
                        (Some("thread-1"), true)
                    );
                    Ok(json!({
                        "data": [
                            { "id": "installed", "name": "Installed", "isAccessible": true },
                            { "id": "disabled", "name": "Disabled", "isAccessible": true, "isEnabled": false },
                            { "id": "directory", "name": "Directory", "isAccessible": false }
                        ],
                        "nextCursor": null
                    }))
                }
                "app/read" => {
                    let params = serde_json::from_value::<AppsReadParams>(
                        params.expect("app/read params"),
                    )?;
                    assert_eq!(params.thread_id.as_deref(), Some("thread-1"));
                    assert!(!params.include_tools);
                    assert!(params.app_ids.iter().all(|id| id.starts_with("app-")));
                    read_batches.push(params.app_ids.len());

                    if responses == MockResponses::FirstBatchFails && read_batches.len() == 1 {
                        Err(codex_app_server_protocol::JSONRPCErrorError {
                            code: -32603,
                            message: "metadata service unavailable".to_string(),
                            data: None,
                        })
                    } else {
                        let apps = params
                            .app_ids
                            .into_iter()
                            .filter(|id| id != "app-102")
                            .map(|id| json!({ "id": id, "name": format!("Connector {id}") }))
                            .collect::<Vec<_>>();
                        Ok(json!({ "apps": apps, "missingAppIds": ["app-102"] }))
                    }
                }
                method => panic!("unexpected app-server request: {method}"),
            };
            let _ = response_tx.send(Ok(response));
        }

        Ok::<_, anyhow::Error>(read_batches)
    });

    let snapshot = fetch_installed_connector_mentions(
        AppServerRequestHandle::InProcess(client.request_handle()),
        Some("thread-1".to_string()),
        /*force_refresh*/ true,
    )
    .await?;
    client.shutdown().await?;
    Ok((snapshot, server.await??))
}

#[tokio::test]
async fn installed_connector_mentions_read_callable_apps_in_bounded_thread_scoped_batches()
-> Result<()> {
    let (snapshot, read_batches) = load_mock_mentions(MockResponses::FirstBatchFails).await?;
    assert_eq!(read_batches, vec![100, 3]);
    assert_eq!(snapshot.connectors.len(), 105);
    assert!(snapshot.connectors[103..].iter().all(|app| !app.is_enabled));
    let selected_apps = snapshot
        .connectors
        .iter()
        .filter(|app| ["app-000", "app-100", "app-102"].contains(&app.id.as_str()))
        .map(|app| app.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        selected_apps,
        ["Connector app-100", "Runtime 000", "app-102"]
    );
    Ok(())
}

#[tokio::test]
async fn installed_connector_mentions_fall_back_for_legacy_app_servers() -> Result<()> {
    let (snapshot, read_batches) = load_mock_mentions(MockResponses::Unsupported).await?;

    assert!(read_batches.is_empty());
    assert_eq!(
        snapshot.connectors,
        serde_json::from_value::<Vec<AppInfo>>(json!([
            { "id": "installed", "name": "Installed", "isAccessible": true },
            { "id": "disabled", "name": "Disabled", "isAccessible": true, "isEnabled": false }
        ]))?
    );
    Ok(())
}
