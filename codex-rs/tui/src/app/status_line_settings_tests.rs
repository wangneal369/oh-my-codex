#![cfg(test)]

use crate::app::test_support::make_test_app;
use crate::chatwidget::tests::render_bottom_popup;
use codex_config::types::BuiltinStatusLine;
use codex_config::types::StatusLineProviderId;
use codex_config::types::StatusLineSelection;
use pretty_assertions::assert_eq;


#[tokio::test]
async fn reloading_the_local_provider_preserves_the_server_feature_gate() {
    let mut app = make_test_app().await;
    let path = app.local_settings.user_config_path.clone();
    let configured = "[features]\ntui_extensions_statusline = true\n[tui]\nstatus_line = []\nstatus_line_provider = { tool='line', server='fixture' } # local formatting\n";
    std::fs::write(&path, configured).unwrap();
    app.cli_kv_overrides = vec![(
        "tui.status_line_provider".into(),
        toml::toml! {
            server = "fixture"
            tool = "line"
        }
        .into(),
    )];
    app.refresh_in_memory_config_from_disk().await.unwrap();
    assert!(
        !render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80).contains("Initializing status line…")
    );
    app.thread_ledger.current_mut().chat_widget.statusline_feature_enabled = true;
    app.thread_ledger.current_mut().chat_widget.refresh_status_line();
    assert!(
        render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80).contains("Initializing status line…")
    );

    let selected = app
        .local_settings
        .tui
        .status_line_provider
        .as_deref()
        .unwrap()
        .clone();
    std::fs::write(&path, configured.replace("tool='line'", "tool='elsewhere'")).unwrap();
    app.save_status_line_provider(selected, /*provider_from_picker*/ None)
        .await
        .unwrap();
    let stored: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        stored["tui"]["status_line_provider"]["tool"].as_str(),
        Some("line")
    );
    std::fs::write(&path, configured.replace("= true", "= false")).unwrap();
    app.refresh_in_memory_config_from_disk().await.unwrap();
    assert!(
        render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80).contains("Initializing status line…")
    );
}
