#![cfg(test)]

//! Hold completions across focus and connection changes while recording the actual writes.

use super::session_lifecycle_requests::recorded_params;
use super::session_lifecycle_requests::start_recording_remote_app_server;
use super::view_routing_tests::widget;
use super::*;
use codex_app_server_client::RequestResult;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::io::Result as IoResult;
use tokio::sync::mpsc::Receiver;
use tokio::time::timeout;

fn plugin_toggle(cwd: &Path, enabled: bool) -> AppEvent {
    AppEvent::SetPluginEnabled {
        cwd: cwd.to_owned(),
        plugin_id: "docs@local".into(),
        enabled,
    }
}

async fn next_toggle(events: &mut UnboundedReceiver<AppEvent>) -> Result<AppEvent> {
    loop {
        let event = timeout(Duration::from_secs(/*secs*/ 10), events.recv())
            .await?
            .unwrap();
        if matches!(&event, AppEvent::BackendCompletion { event, .. }
            if matches!(event.as_ref(), AppEvent::ConfigToggleSaved(_)))
        {
            return Ok(event);
        }
    }
}

async fn finish(
    app: &mut App,
    tui: &mut tui::Tui,
    server: &mut AppServerSession,
    events: &mut UnboundedReceiver<AppEvent>,
) -> Result<()> {
    let event = next_toggle(events).await?;
    let event = app.accept_backend_completion(event).unwrap();
    app.handle_event(tui, server, event).await?;
    Ok(())
}

#[tokio::test]
async fn queued_toggles_stay_on_their_connection_across_backend_switches() -> Result<()> {
    let (mut app, mut tui, mut events) = Box::pin(make_routed_test_app()).await?;
    let other = make_test_app().await;
    let (mut a, requests_a, proxy_a) = start_recording_remote_app_server(&app.config).await?;
    let (mut b, requests_b, proxy_b) = start_recording_remote_app_server(&other.config).await?;
    let first = a.backend_id().thread(ThreadId::new());
    let second = b.backend_id().thread(ThreadId::new());
    app.bind_test_backend(first.backend_id);
    app.bind_thread_view(Some(first.thread_id));
    app.insert_attached_widget(second, widget(&app, &mut tui), /*task_root*/ None);
    let cwd = app.config.cwd.to_path_buf();
    let plugin = |enabled| plugin_toggle(&cwd, enabled);
    let hook = |enabled: bool| AppEvent::SetHookEnabled {
        key: "docs@local".into(),
        enabled,
    };

    let toggles: [&dyn Fn(bool) -> AppEvent; 2] = [&plugin, &hook];
    for toggle in toggles {
        for enabled in [true, false] {
            app.handle_event(&mut tui, &mut a, toggle(enabled)).await?;
        }
        let saved_a = next_toggle(&mut events).await?;
        app.select_loaded_view(second);

        // The same key on B is independent. Its last toggle matches the in-flight write.
        for enabled in [true, false, true] {
            app.handle_event(&mut tui, &mut b, toggle(enabled)).await?;
        }
        let saved_b = next_toggle(&mut events).await?;
        for event in [saved_a, saved_b] {
            let event = app.accept_backend_completion(event).unwrap();
            app.handle_event(&mut tui, &mut b, event).await?;
        }
        finish(&mut app, &mut tui, &mut b, &mut events).await?;
        assert!(app.pending_toggles.is_empty());
        app.select_loaded_view(first);
    }
    let batch = |path: &str, value: serde_json::Value| {
        json!({
            "edits": [{"keyPath": path, "value": value, "mergeStrategy": "upsert"}],
            "reloadUserConfig": true, "filePath": null, "expectedVersion": null
        })
    };
    let [plugin_on, plugin_off] =
        [true, false].map(|enabled| batch("plugins.docs@local", json!({"enabled": enabled})));
    let [hook_on, hook_off] = [true, false]
        .map(|enabled| batch("hooks.state", json!({"docs@local": {"enabled": enabled}})));
    let writes = |requests| recorded_params(requests, "config/batchWrite");
    assert_eq!(
        writes(&requests_a),
        [plugin_on.clone(), plugin_off, hook_on.clone(), hook_off]
    );
    assert_eq!(writes(&requests_b), [plugin_on, hook_on]);
    a.shutdown().await?;
    b.shutdown().await?;
    proxy_a.await??;
    proxy_b.await??;
    Ok(())
}

fn open_picker(app: &mut App, enabled: bool) -> Result<()> {
    let cwd = app.config.cwd.to_path_buf();
    let response = serde_json::from_value(json!({"marketplaces": [{
        "name": "local", "path": cwd, "plugins": [{
            "id": "docs@local", "name": "docs", "source": {"type": "local", "path": cwd},
            "installed": true, "enabled": enabled, "installPolicy": "AVAILABLE", "authPolicy": "ON_INSTALL"
        }]
    }]}))?;
    app.thread_ledger.current_mut().chat_widget.open_plugins_list(cwd, response);
    Ok(())
}

fn assert_picker(app: &App, expected: &str) {
    let popup = render_bottom_popup(&app.thread_ledger.current().chat_widget, /*width*/ 100);
    assert!(popup.contains(expected), "{popup}");
}


fn rejection() -> IoResult<RequestResult> {
    Ok(Err(JSONRPCErrorError {
        code: -32600,
        message: "write failed".into(),
        data: Some(json!({"detail": "opaque server data"})),
    }))
}


