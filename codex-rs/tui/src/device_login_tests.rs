#![cfg(test)]
//! Exercise gateway sign-in over the app-server protocol and snapshot the device prompt.

use crate::app_server_session::AppServerSession;
use crate::app_server_session::ThreadParamsMode;
use crate::backend_id::BackendId;
use crate::resume_picker::SessionSelection;
use crate::resume_picker::SessionTarget;
use codex_protocol::ThreadId;
use core_test_support::load_default_config_for_test;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::sync::Arc;
use std::sync::Mutex;

#[test]
fn device_prompt_shows_where_to_enter_the_code_and_how_to_cancel() {
    let prompt = codex_app_server_protocol::GatewayOAuthPrompt {
        login_id: "attempt".into(),
        verification_url: "https://login.example.com/device".into(),
        user_code: "ABCD-EFGH".into(),
    };
    let backend = crate::test_backend::VT100Backend::new(/*width*/ 80, /*height*/ 16);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| {
            crate::onboarding::onboarding_screen::render_gateway_device_prompt(
                &prompt,
                frame.area(),
                frame.buffer_mut(),
            )
        })
        .unwrap();
    insta::assert_snapshot!(terminal.backend().to_string());
}

#[tokio::test]
async fn login_success_is_not_lost_while_waiting_for_the_device_code() -> color_eyre::Result<()> {
    let (mut session, gateway) = gateway_session([
        vec![gateway_needs_sign_in(/*id*/ 1)],
        vec![
            json!({"id":"approval","method":"item/fileChange/requestApproval","params":{
                "threadId":"thread", "turnId":"turn", "itemId":"edit", "startedAtMs":0
            }}),
            json!({"method":"account/gatewayOAuth/changed","params":{
                "providerId":"company","loginId":"old","status":"failed","authUrl":null,"error":"Cancelled"
            }}),
            json!({"method":"account/gatewayOAuth/changed","params":{
                "providerId":"company","loginId":"device","status":"succeeded","authUrl":null,"error":null
            }}),
            device_login_response(/*id*/ 2),
        ],
    ]).await?;
    let prompt = start_at_startup(&mut session).await?.expect("device code");
    let origin = session.request_handle();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let event = session.next_event().await.expect("session open");
            if super::handle_event_during_device_login(&prompt, event.event, &origin).await? {
                break;
            }
        }
        Ok::<_, std::io::Error>(())
    })
    .await??;
    let received = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(msg) = gateway.messages().into_iter().nth(2) {
                return msg;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(received["id"], "approval");
    assert_eq!(received["error"]["code"], -32000);
    Ok(())
}

#[tokio::test]
async fn selecting_openai_skips_gateway_sign_in() -> color_eyre::Result<()> {
    let (mut session, gateway) = gateway_session([vec![json!({"id":1,"result":{
        "providerId":"openai","providerName":"OpenAI","required":false,"status":null
    }})]])
    .await?;
    session.model_provider_override = Some("openai".into());
    let home = tempfile::tempdir()?;
    let config = load_default_config_for_test(&home).await;
    let prompt = super::start_if_needed(
        &mut session,
        &SessionSelection::StartFresh,
        &config,
        async { panic!("OpenAI sign-in should not probe for a browser") },
    )
    .await?;
    assert_eq!(prompt, None);
    let requests = gateway.messages();
    assert_eq!(requests[0]["params"], json!({"modelProvider":"openai"}));
    assert!(
        requests
            .iter()
            .all(|request| request["method"] != "account/gatewayOAuth/login")
    );
    Ok(())
}

#[tokio::test]
async fn legacy_servers_skip_device_login_but_current_servers_report_read_errors()
-> color_eyre::Result<()> {
    let reason = "Named read rejected";
    for legacy in [true, false] {
        let mut state =
            json!({"providerId":"openai","providerName":"OpenAI","required":false,"status":null});
        if !legacy {
            state["supportsDeviceAuth"] = json!(false);
        }
        let (mut session, gateway) = gateway_session([
            vec![json!({"id":1,"error":{"code":-32600,"message":reason}})],
            vec![json!({"id":2,"result":state})],
        ])
        .await?;
        session.model_provider_override = Some("company".into());
        let result = start_at_startup(&mut session).await;
        if legacy {
            assert_eq!(result?, None);
        } else {
            assert!(result.unwrap_err().to_string().contains(reason));
        }
        let probe = gateway.messages()[1].clone();
        assert_eq!(probe["method"], "account/gatewayOAuth/read");
        assert!(probe["params"].is_null());
    }
    Ok(())
}

#[tokio::test]
async fn resuming_a_running_thread_signs_in_to_its_saved_gateway() -> color_eyre::Result<()> {
    let home = tempfile::tempdir()?;
    let id = ThreadId::new();
    let thread = json!({"id":id, "sessionId":id, "preview":"", "ephemeral":false,
        "modelProvider":"company", "status":{"type":"idle"}, "createdAt":0, "updatedAt":0,
        "cwd":home.path(), "cliVersion":"1", "source":"cli", "turns":[]});
    let (mut session, gateway) = gateway_session([
        vec![json!({"id":1,"result":{"thread":thread}})],
        vec![gateway_needs_sign_in(/*id*/ 2)],
        vec![device_login_response(/*id*/ 3)],
    ])
    .await?;
    session.model_provider_override = Some("openai".into());
    let resume = SessionSelection::Resume(SessionTarget {
        backend_id: session.backend_id(),
        thread_id: id,
        path: None,
        cwd: None,
        history_mode: None,
    });
    let config = load_default_config_for_test(&home).await;
    let prompt =
        super::start_if_needed(&mut session, &resume, &config, std::future::ready(true)).await?;
    assert!(prompt.is_some());
    let requests = gateway.messages();
    assert_eq!(requests[1]["params"], json!({"modelProvider":"company"}));
    assert_eq!(
        requests[2]["params"],
        json!({"modelProvider":"company","target":null,"deviceAuth":true})
    );
    Ok(())
}

async fn start_at_startup(
    session: &mut AppServerSession,
) -> color_eyre::Result<Option<codex_app_server_protocol::GatewayOAuthPrompt>> {
    let home = tempfile::tempdir()?;
    let config = load_default_config_for_test(&home).await;
    Ok(super::start_if_needed(
        session,
        &SessionSelection::StartFresh,
        &config,
        std::future::ready(true),
    )
    .await?)
}

struct ScriptedGateway {
    messages: Arc<Mutex<Vec<Value>>>,
}

impl ScriptedGateway {
    fn messages(&self) -> Vec<Value> {
        self.messages.lock().unwrap().clone()
    }
}

async fn gateway_session(
    replies: impl IntoIterator<Item = Vec<Value>>,
) -> color_eyre::Result<(AppServerSession, ScriptedGateway)> {
    let mut script = replies.into_iter().collect::<Vec<_>>().into_iter();
    let messages = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&messages);
    let (client, mut commands, events_tx) =
        codex_app_server_client::InProcessAppServerClient::channel(/*capacity*/ 8);
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                codex_app_server_client::InProcessCommand::Request {
                    request,
                    response_tx,
                } => {
                    let req_json = serde_json::to_value(&*request).unwrap();
                    recorded.lock().unwrap().push(req_json);
                    if let Some(batch) = script.next() {
                        for item in batch {
                            if item.get("method").is_some() && item.get("id").is_some() {
                                if let Ok(server_req) = serde_json::from_value::<
                                    codex_app_server_protocol::ServerRequest,
                                >(item)
                                {
                                    let _ = events_tx.send(
                                        codex_app_server_client::InProcessServerEvent::ServerRequest(
                                            Box::new(server_req),
                                        ),
                                    );
                                }
                            } else if item.get("method").is_some() {
                                if let Ok(notif) = serde_json::from_value::<
                                    codex_app_server_protocol::ServerNotification,
                                >(item)
                                {
                                    let _ = events_tx.send(
                                        codex_app_server_client::InProcessServerEvent::ServerNotification(
                                            Box::new(notif),
                                        ),
                                    );
                                }
                            } else if let Some(err) = item.get("error") {
                                let _ = response_tx.send(Ok(Err(
                                    serde_json::from_value(err.clone()).unwrap(),
                                )));
                                break;
                            } else {
                                let _ = response_tx.send(Ok(Ok(item["result"].clone())));
                                break;
                            }
                        }
                    }
                }
                codex_app_server_client::InProcessCommand::RejectServerRequest {
                    request_id,
                    error,
                    response_tx,
                } => {
                    recorded
                        .lock()
                        .unwrap()
                        .push(json!({"id": request_id, "error": error}));
                    let _ = response_tx.send(Ok(()));
                }
                codex_app_server_client::InProcessCommand::ResolveServerRequest {
                    request_id,
                    result,
                    response_tx,
                } => {
                    recorded
                        .lock()
                        .unwrap()
                        .push(json!({"id": request_id, "result": result}));
                    let _ = response_tx.send(Ok(()));
                }
                codex_app_server_client::InProcessCommand::Shutdown { response_tx } => {
                    let _ = response_tx.send(Ok(()));
                    break;
                }
                _ => {}
            }
        }
    });
    Ok((
        AppServerSession::new(
            BackendId::new(),
            codex_app_server_client::AppServerClient::InProcess(client),
            ThreadParamsMode::Embedded,
        ),
        ScriptedGateway { messages },
    ))
}

fn device_login_response(id: i64) -> Value {
    json!({"id": id, "result": {"prompt": {
        "loginId": "device", "verificationUrl": "https://login.example/device", "userCode": "ABCD-EFGH"
    }}})
}

fn gateway_needs_sign_in(id: i64) -> Value {
    json!({"id": id, "result": {
        "providerId": "company", "providerName": "Company", "required": true,
        "supportsDeviceAuth": true, "status": "notReady"
    }})
}
