//! Optional catalog discovery uses the public RPC and never prevents ordinary bootstrap.

use super::*;
use crate::legacy_core::config::ConfigBuilder;
use codex_protocol::config_types::CollaborationModeMask;
use codex_protocol::config_types::ModeKind;
use codex_protocol::openai_models::ReasoningEffort;
use pretty_assertions::assert_eq;
use serde_json::json;

#[tokio::test]
async fn collaboration_catalog_is_optional_and_refetched_on_bootstrap() -> Result<()> {
    for (initial_reply, launch_provider) in [
        Some(json!({"error": {"code": -32601, "message": "Method not found"}})),
        Some(json!({"error": {"code": -32600, "message": "Experimental API unavailable"}})),
        Some(json!({"error": {"code": -32603, "message": "Discovery failed"}})),
        Some(json!({"result": {"data": []}})),
        Some(json!({"result": {"data": "invalid"}})),
        None,
    ]
    .into_iter()
    .map(|reply| (reply, None))
    .chain(["ollama", "lmstudio"].map(|id| (Some(json!({"result": {"data": []}})), Some(id))))
    {
        let codex_home = tempfile::tempdir()?;
        let mut config = ConfigBuilder::default()
            .codex_home(codex_home.path().to_path_buf())
            .harness_overrides(crate::legacy_core::config::ConfigOverrides {
                model_provider: launch_provider.map(str::to_owned),
                ..Default::default()
            })
            .build()
            .await?;
        config.model = Some("task-model".into());
        let (client, mut commands, _events) =
            codex_app_server_client::InProcessAppServerClient::channel(/*capacity*/ 8);
        let server = tokio::spawn(async move {
            let mut catalog_requests = 0;
            let mut provider = "first";
            while let Some(command) = commands.recv().await {
                match command {
                    codex_app_server_client::InProcessCommand::Request {
                        request,
                        response_tx,
                    } => {
                        let req_json = serde_json::to_value(&*request)?;
                        let method = req_json["method"].as_str().unwrap_or_default();
                        let reply = match method {
                            "account/read" => {
                                assert!(launch_provider.is_none());
                                json!({"result": {"account": null, "requiresOpenaiAuth": true}})
                            }
                            "config/read" => {
                                json!({"result": {"config": {"model_provider": provider}}})
                            }
                            "model/list" => {
                                assert_eq!(
                                    req_json["params"]["modelProvider"],
                                    launch_provider.unwrap_or(provider)
                                );
                                provider = "second";
                                json!({"result": {"data": [], "nextCursor": null}})
                            }
                            "configRequirements/read" => json!({"result": {"requirements": null}}),
                            "collaborationMode/list" => {
                                assert_eq!(req_json["params"], json!({}));
                                catalog_requests += 1;
                                if catalog_requests == 1 {
                                    let Some(reply) = initial_reply.clone() else {
                                        std::mem::forget(response_tx);
                                        continue;
                                    };
                                    reply
                                } else {
                                    json!({"result": {"data": [{"name": "Server plan", "mode": "plan", "model": "server-model", "reasoning_effort": "high"}]}})
                                }
                            }
                            other => panic!("unexpected request: {other}"),
                        };
                        let result = if let Some(err) = reply.get("error") {
                            Err(serde_json::from_value(err.clone())?)
                        } else {
                            Ok(reply["result"].clone())
                        };
                        let _ = response_tx.send(Ok(result));
                    }
                    codex_app_server_client::InProcessCommand::Shutdown { response_tx } => {
                        let _ = response_tx.send(Ok(()));
                        break;
                    }
                    _ => {}
                }
            }
            Ok::<_, color_eyre::Report>(catalog_requests)
        });
        let mut session = AppServerSession::new(
            crate::backend_id::BackendId::new(),
            AppServerClient::InProcess(client),
            ThreadParamsMode::Embedded,
        );
        session.model_provider_override = launch_provider.map(str::to_owned);
        session.prefetch_model_list(&config);
        let initial = session.bootstrap(&config).await?;
        assert_eq!(
            initial.catalog_provider.as_deref(),
            Some(launch_provider.unwrap_or("first"))
        );
        assert_eq!(initial.requires_openai_auth, launch_provider.is_none());
        assert_eq!(
            (initial.default_model, initial.collaboration_modes),
            (Some("task-model".into()), vec![])
        );
        let refreshed = session.bootstrap(&config).await?;
        assert_eq!(
            refreshed.catalog_provider.as_deref(),
            Some(launch_provider.unwrap_or("second"))
        );
        assert_eq!(
            refreshed.collaboration_modes,
            vec![CollaborationModeMask {
                name: "Server plan".into(),
                mode: Some(ModeKind::Plan),
                model: Some("server-model".into()),
                reasoning_effort: Some(Some(ReasoningEffort::High)),
                developer_instructions: Some(None),
            }]
        );
        if launch_provider.is_some() {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            session.fetch_models(
                uuid::Uuid::new_v4(),
                &crate::model_catalog::ModelCatalog::new(Vec::new(), /*provider*/ None),
                /*timeout*/ None,
                crate::app_event_sender::AppEventSender::new(tx),
            );
            assert!(
                matches!(rx.recv().await, Some(crate::app_event::AppEvent::ModelsLoaded { result: Ok(models), .. }) if models.is_empty())
            );
        }
        session.shutdown().await?;
        assert_eq!(server.await??, 2);
    }
    Ok(())
}
