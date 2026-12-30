use super::*;
use crate::legacy_core::config::ConfigBuilder;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

#[tokio::test]
async fn discovery_preserves_config_scope_and_bounds_server_requests() {
    let home = tempfile::tempdir().unwrap();
    for case in [
        "local",
        "session-only",
        "remote",
        "remote-default",
        "thread",
        "legacy",
        "empty",
        "unsupported",
        "config-error",
        "cycle",
        "limit",
        "timeout",
    ] {
        let mode = if matches!(case, "local" | "session-only" | "timeout") {
            ThreadParamsMode::Embedded
        } else {
            ThreadParamsMode::Remote
        };
        let overrides = if case == "session-only" {
            vec![
                (
                    "permissions.session-only.extends".into(),
                    ":workspace".into(),
                ),
                ("default_permissions".into(), "session-only".into()),
            ]
        } else {
            Vec::new()
        };
        let config = ConfigBuilder::default()
            .codex_home(home.path().to_path_buf())
            .cli_overrides(overrides)
            .build()
            .await
            .unwrap();
        let thread_cwd = (case == "thread").then_some(std::path::Path::new("/thread"));
        let remote_cwd = (case != "remote-default").then_some("/server");
        let cwd = thread_cwd.map(|path| path.to_str().unwrap()).or_else(|| {
            if mode == ThreadParamsMode::Embedded {
                config.cwd.to_str()
            } else {
                remote_cwd
            }
        });
        let data = json!([
            {"id": ":workspace", "description": null, "allowed": true},
            {"id": "remote-profile", "description": "Server description", "allowed": true}
        ]);
        let requirements = json!({"allowedPermissionProfiles": {"remote-profile": true}});
        let mut replies = vec![json!({"result": {"requirements": requirements}})];
        replies.extend(match case {
            "empty" => vec![json!({"result": {"data": [], "nextCursor": null}})],
            "unsupported" => vec![json!({"error": {"code": -32601, "message": "Unknown method"}})],
            "config-error" => {
                vec![json!({"error": {"code": -32603, "message": "Invalid project config"}})]
            }
            "cycle" => vec![json!({"result": {"data": [], "nextCursor": "repeat"}}); 2],
            "limit" => (0..10)
                .map(|i| json!({"result": {"data": [], "nextCursor": i.to_string()}}))
                .collect(),
            _ => vec![
                json!({"result": {"data": [data[0]], "nextCursor": "second"}}),
                json!({"result": {"data": [data[1]], "nextCursor": null}}),
            ],
        });
        if case == "timeout" {
            replies = vec![Value::Null; 4];
        }
        let (client, mut commands, _events) =
            codex_app_server_client::InProcessAppServerClient::channel(/*capacity*/ 8);
        let server = tokio::spawn(async move {
            let mut replies = replies.into_iter();
            let mut requests = Vec::new();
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
                let req_json = serde_json::to_value(&*request).unwrap();
                requests.push(req_json);
                let response = replies.next().expect("unexpected discovery request");
                if response.is_null() {
                    std::mem::forget(response_tx);
                    continue;
                }
                let result = if let Some(err) = response.get("error") {
                    Err(serde_json::from_value(err.clone()).unwrap())
                } else {
                    Ok(response["result"].clone())
                };
                let _ = response_tx.send(Ok(result));
            }
            requests
        });
        let session = AppServerSession::new(
            crate::backend_id::BackendId::new(),
            codex_app_server_client::AppServerClient::InProcess(client),
            mode,
        )
        .with_remote_cwd_override(remote_cwd.map(std::path::PathBuf::from));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        if case == "timeout" {
            tokio::time::pause();
        } // Keep real time for the socket handshake.
        for _ in 0..if case == "timeout" { 4 } else { 1 } {
            fetch(
                &session,
                Uuid::new_v4(),
                &config,
                thread_cwd,
                AppEventSender::new(tx.clone()),
            );
            let AppEvent::PermissionProfilesLoaded { result, .. } = rx.recv().await.unwrap() else {
                panic!("expected discovery result")
            };
            let error = match case {
                "unsupported" => Some("Upgrade"),
                "config-error" => Some("Invalid project config"),
                "cycle" | "limit" => Some("pagination limit"),
                "timeout" => Some("timed out"),
                _ => None,
            };
            if let Some(error) = error {
                assert!(result.unwrap_err().contains(error));
                continue;
            }
            let discovery = result.unwrap();
            if case == "empty" {
                assert!(discovery.profiles.is_empty());
            } else {
                assert_eq!(serde_json::to_value(&discovery.profiles).unwrap(), data);
                assert_eq!(
                    discovery.requirements,
                    Some(serde_json::from_value(requirements.clone()).unwrap())
                );
            }
        }
        session.shutdown().await.unwrap();
        let requests = server.await.unwrap();
        match case {
            "timeout" => {
                assert_eq!(requests.len(), 4);
                let ids: HashSet<_> = requests.iter().map(|request| &request["id"]).collect();
                assert_eq!(ids.len(), requests.len());
            }
            "local" | "session-only" | "remote" | "remote-default" | "thread" | "legacy" => {
                let pages: Vec<_> = requests
                    .iter()
                    .filter(|request| request["method"] == "permissionProfile/list")
                    .map(|request| request["params"].clone())
                    .collect();
                assert_eq!(
                    pages,
                    vec![
                        json!({"cwd": cwd, "limit": 100, "cursor": null}),
                        json!({"cwd": cwd, "limit": 100, "cursor": "second"})
                    ]
                );
            }
            _ => {}
        }
        if case == "timeout" {
            tokio::time::resume();
        }
    }
}

#[tokio::test]
async fn cloud_discovery_reports_server_selected_permissions_without_sending_requests() {
    let home = tempfile::tempdir().unwrap();
    let config = ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .build()
        .await
        .unwrap();
    let (client, mut commands, _events) =
        codex_app_server_client::CloudClient::channel(/*capacity*/ 1);
    let session = AppServerSession::new(
        crate::backend_id::BackendId::new(),
        codex_app_server_client::AppServerClient::Cloud(client),
        ThreadParamsMode::Cloud,
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    fetch(
        &session,
        Uuid::new_v4(),
        &config,
        /*thread_cwd*/ None,
        AppEventSender::new(tx),
    );

    let AppEvent::PermissionProfilesLoaded { result, .. } = rx.recv().await.unwrap() else {
        panic!("expected discovery result")
    };
    insta::assert_snapshot!(result.unwrap_err(), @"Cloud conversations use server-selected permissions.");
    assert!(commands.try_recv().is_err());
}
