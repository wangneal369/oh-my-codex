//! Exercises migration over shared transports with interleaved import completions.

use super::*;
use crate::external_agent_config_migration::flow::ExternalAgentConfigMigrationFlowOutcome;
use crate::external_agent_config_migration::flow::handle_external_agent_config_migration_prompt;
use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::ServerNotification;
use pretty_assertions::assert_eq;
use serde_json::json;

#[tokio::test]
async fn external_agent_config_migration_over_shared_transport() -> Result<()> {
    for mode in [ThreadParamsMode::Embedded, ThreadParamsMode::Remote] {
        let (client, mut commands, events_tx) =
            codex_app_server_client::InProcessAppServerClient::channel(/*capacity*/ 8);
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            let mut import_attempts = 0;
            while let Some(command) = commands.recv().await {
                let codex_app_server_client::InProcessCommand::Request {
                    request,
                    response_tx,
                } = command
                else {
                    if let codex_app_server_client::InProcessCommand::Shutdown { response_tx } =
                        command
                    {
                        let _ = response_tx.send(Ok(()));
                        break;
                    }
                    continue;
                };
                let req_json = serde_json::to_value(&*request)?;
                let method = req_json["method"].as_str().unwrap_or_default().to_string();
                let params = req_json["params"].clone();
                let reply = match method.as_str() {
                    "externalAgentConfig/detect" => {
                        requests.push((method, params));
                        Ok(json!({"items": [], "connectors": []}))
                    }
                    "externalAgentConfig/import" => {
                        requests.push((method, params));
                        import_attempts += 1;
                        if import_attempts == 1 {
                            Err(codex_app_server_protocol::JSONRPCErrorError {
                                code: -32603,
                                message: "retry import".to_string(),
                                data: None,
                            })
                        } else {
                            // A fast completion can already be queued when the RPC returns.
                            for import_id in ["other-client", "this-client"] {
                                let notification: ServerNotification = serde_json::from_value(json!({
                                    "method": "externalAgentConfig/import/completed",
                                    "params": {"importId": import_id, "itemTypeResults": []}
                                }))?;
                                let _ = events_tx.send(
                                    codex_app_server_client::InProcessServerEvent::ServerNotification(
                                        Box::new(notification),
                                    ),
                                );
                            }
                            Ok(json!({"importId": "this-client"}))
                        }
                    }
                    other => panic!("unexpected request: {other}"),
                };
                let _ = response_tx.send(Ok(reply));
            }
            Ok::<_, color_eyre::Report>(requests)
        });
        let mut session = AppServerSession::new(
            crate::backend_id::BackendId::new(),
            AppServerClient::InProcess(client),
            mode,
        );
        let workspace = tempfile::tempdir()?;
        let cwd = workspace.path();
        let mut tui = crate::tui::test_support::make_test_tui()?;
        // Exercise the actual /import entry point, including remote home-only detection.
        for cwd in [Some(cwd), None] {
            assert!(matches!(
                handle_external_agent_config_migration_prompt(&mut tui, &mut session, cwd)
                    .await
                    .map_err(|err| color_eyre::eyre::eyre!(err))?,
                ExternalAgentConfigMigrationFlowOutcome::NoItems
            ));
        }
        let items = json!([
            {"itemType": "SKILLS", "description": "Skills", "cwd": null, "details": null},
            {"itemType": "PLUGINS", "description": "Plugins", "cwd": null, "details": null},
            {"itemType": "MCP_SERVER_CONFIG", "description": "MCP", "cwd": null, "details": null}
        ]);
        let source = "claude-code";
        assert!(
            session
                .external_agent_config_import(serde_json::from_value(items.clone())?, source.into())
                .await
                .is_err()
        );
        assert!(!session.external_agent_config_import_in_progress());
        session
            .external_agent_config_import(serde_json::from_value(items.clone())?, source.into())
            .await?;
        assert!(session.external_agent_config_import_in_progress());
        let err = session
            .external_agent_config_import(serde_json::from_value(items.clone())?, source.into())
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            EXTERNAL_AGENT_CONFIG_IMPORT_IN_PROGRESS_MESSAGE
        );
        for (import_id, consumed) in [("other-client", false), ("this-client", true)] {
            let event =
                tokio::time::timeout(Duration::from_secs(/*secs*/ 5), session.next_event()).await?;
            let Some(AppServerEvent::ServerNotification(notification)) =
                event.map(|event| event.event)
            else {
                panic!("expected import completion");
            };
            let ServerNotification::ExternalAgentConfigImportCompleted(notification) =
                *notification
            else {
                panic!("expected import completion");
            };
            assert_eq!(notification.import_id, import_id);
            assert_eq!(
                session.consume_external_agent_config_import_completion(import_id),
                consumed
            );
            assert_eq!(
                session.external_agent_config_import_in_progress(),
                !consumed
            );
        }
        assert!(!session.consume_external_agent_config_import_completion("this-client"));
        session.shutdown().await?;
        let mut expected = Vec::new();
        for cwds in [json!([cwd]), json!(null)] {
            for source in ["claude-code", "cursor"] {
                expected.push((
                    "externalAgentConfig/detect".to_string(),
                    json!({
                        "includeHome": true, "cwds": cwds, "maxSessionAgeDays": null,
                        "maxSessions": null, "source": null, "migrationSource": source
                    }),
                ));
            }
        }
        for _ in 0..2 {
            expected.push((
                "externalAgentConfig/import".to_string(),
                json!({
                    "migrationItems": items, "source": "cli", "providerId": source,
                    "migrationSource": source
                }),
            ));
        }
        assert_eq!(server.await??, expected);
    }
    Ok(())
}
