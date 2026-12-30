//! Exercise Analytics plan discovery and report recovery while connected to an app-server.
use super::tests::connected_view;
use codex_app_server_client::InProcessAppServerClient;
use codex_app_server_client::InProcessCommand;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use wiremock::Mock;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;

pub(in crate::analytics) fn sign_in(
    status: &watch::Sender<Value>,
    account: &str,
    user: &str,
    plan: &str,
) {
    status.send_replace(json!({
        "authMethod": "chatgpt", "authToken": "test-access-token",
        "user": user, "workspace": account, "plan": plan
    }));
}

pub(crate) async fn test_server(
    origin: String,
    plan: &str,
) -> (watch::Sender<Value>, InProcessAppServerClient) {
    let (login, status) = watch::channel(Value::Null);
    sign_in(&login, "account-a", "user-a", plan);

    let (client, mut commands, _events) = InProcessAppServerClient::channel(/*capacity*/ 8);
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                InProcessCommand::Request {
                    request,
                    response_tx,
                } => {
                    let rpc = serde_json::to_value(&*request).unwrap();
                    let result = match rpc["method"].as_str().unwrap() {
                        "account/read" => {
                            let auth = status.borrow();
                            json!({"account":{"type":"chatgpt","email":"analytics@example.test","planType":"plus"},
                                "requiresOpenaiAuth":true,"userId":auth["user"],
                                "workspaceRouting":{"chatgptAccountId":auth["workspace"],
                                    "backendOrigin":origin,"accountRoutingOverride":"NO_CONSTRAINT"}})
                        }
                        "account/rateLimits/read" => {
                            assert_eq!(rpc["params"]["excludeResetCreditDetails"], true);
                            let auth = status.borrow();
                            json!({"accountId":auth.get("usageAccount").unwrap_or(&auth["workspace"]),
                                "rateLimits":{"planType":auth["plan"]}})
                        }
                        "getAuthStatus" => {
                            assert_eq!(rpc["params"]["includeToken"], true);
                            let mut auth = status.borrow().clone();
                            if rpc["params"]["refreshToken"] == true {
                                auth["authToken"] = json!("recovered-access-token");
                            }
                            auth
                        }
                        "thread/list" => json!({"data": [], "nextCursor": null}),
                        method => panic!("unexpected Analytics request {method}"),
                    };
                    let _ = response_tx.send(Ok(Ok(result)));
                }
                InProcessCommand::Shutdown { response_tx } => {
                    let _ = response_tx.send(Ok(()));
                    break;
                }
                _ => {}
            }
        }
    });
    (login, client)
}

#[tokio::test]
async fn connected_reports_share_an_account_and_recover_profile_errors() {
    use crate::analytics::data::Load;
    use crate::analytics::sections::Section;

    let http = crate::analytics::test_support::server().await;
    let failed_profile = Mock::given(method("GET"))
        .and(wiremock::matchers::path("/backend-api/wham/profiles/me"))
        .and(header("chatgpt-account-id", "account-a"))
        .respond_with(ResponseTemplate::new(/*s*/ 503))
        .expect(/*r*/ 1)
        .mount_as_scoped(&http)
        .await;
    let (login, _server, mut view) = connected_view(&http, "enterprise").await;
    crate::analytics::test_support::settle(&mut view).await;
    assert_eq!(
        view.visible_sections(),
        &[
            Section::Summary,
            Section::Credits,
            Section::Usage,
            Section::Plugins,
            Section::Skills,
        ]
    );
    assert!(matches!(view.profile, Load::Error(_)));
    for section in view.visible_sections() {
        if section.report().is_some() {
            assert!(view.sections[*section].history.ready().is_some());
        }
    }
    drop(failed_profile);

    let profile = json!({
        "profile":{"display_name":"Local account","username":"local-user"},
        "stats":{"lifetime_tokens":12345,"peak_daily_tokens":12345,
            "daily_usage_buckets":[{"start_date":"2026-09-09","tokens":12345}]}
    });
    Mock::given(method("GET"))
        .and(wiremock::matchers::path("/backend-api/wham/profiles/me"))
        .and(header("chatgpt-account-id", "account-a"))
        .respond_with(ResponseTemplate::new(/*s*/ 200).set_body_json(profile.clone()))
        .expect(/*r*/ 1)
        .mount(&http)
        .await;
    view.refresh();
    crate::analytics::test_support::settle(&mut view).await;
    assert_eq!(
        view.profile.ready(),
        Some(&serde_json::from_value(profile).unwrap())
    );
    for request in http.received_requests().await.unwrap() {
        assert_eq!(
            request.headers.get("chatgpt-account-id").unwrap(),
            "account-a"
        );
    }
    sign_in(&login, "account-b", "user-b", "enterprise");
    assert!(
        view.live
            .as_ref()
            .unwrap()
            .history(
                super::Report::Usage,
                /*days*/ 7,
                super::Grouping::Surface
            )
            .await
            .is_err()
    );
    view.poll_reports();
    assert!(matches!(view.account, Load::Loading(_)));
    assert!(matches!(view.profile, Load::Unavailable));
    assert!(
        view.sections
            .0
            .iter()
            .all(|section| matches!(section.history, Load::Unavailable))
    );
    crate::analytics::test_support::settle(&mut view).await;
    assert_eq!(
        view.account.ready(),
        Some(&codex_protocol::account::PlanType::Enterprise)
    );
    for section in view.visible_sections() {
        if section.report().is_some() {
            assert!(view.sections[*section].history.ready().is_some());
        }
    }
    http.verify().await;
    view.cancel_loads();
}

#[tokio::test]
async fn account_lookup_failure_recovers_on_refresh_with_the_server_plan() {
    use crate::analytics::data::Load;
    use crate::analytics::sections::Section;

    let http = crate::analytics::test_support::server().await;
    let (login, _server, mut view) = connected_view(&http, "plus").await;
    login.send_modify(|auth| auth["usageAccount"] = json!("other-workspace"));
    view.refresh();
    crate::analytics::test_support::settle(&mut view).await;
    assert!(matches!(view.account, Load::Error(_)));
    assert!(http.received_requests().await.unwrap().is_empty());
    sign_in(&login, "account-a", "user-a", "enterprise");
    Mock::given(method("GET"))
        .and(wiremock::matchers::path("/backend-api/wham/profiles/me"))
        .respond_with(ResponseTemplate::new(/*s*/ 200).set_body_json(json!({"stats": {}})))
        .mount(&http)
        .await;
    view.handle_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('R'),
        crossterm::event::KeyModifiers::NONE,
    ));
    crate::analytics::test_support::settle(&mut view).await;
    assert_eq!(
        view.visible_sections(),
        &[
            Section::Summary,
            Section::Credits,
            Section::Usage,
            Section::Plugins,
            Section::Skills,
        ]
    );
    assert_eq!(
        view.account.ready(),
        Some(&codex_protocol::account::PlanType::Enterprise)
    );
    for section in view.visible_sections() {
        if section.report().is_some() {
            assert!(view.sections[*section].history.ready().is_some());
        }
    }
    http.verify().await;
    view.cancel_loads();
}
