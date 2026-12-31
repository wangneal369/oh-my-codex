//! Black-box end-to-end verification for the lightweight local Codex CLI binary.

use anyhow::Result;
use app_test_support::MockResponsesConfig;
use core_test_support::responses;
use predicates::str::contains;
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use wiremock::Mock;
use wiremock::Request;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn codex_cmd(home: &Path) -> Result<assert_cmd::Command> {
    let mut cmd = assert_cmd::Command::new(codex_utils_cargo_bin::cargo_bin("omc")?);
    cmd.current_dir(home)
        .env("OMC_HOME", home)
        .env("OMC_SQLITE_HOME", home)
        .env_remove("CODEX_HOME")
        .env_remove("CODEX_SQLITE_HOME")
        .env("CODEX_API_KEY", "dummy")
        .env_remove("CODEX_ACCESS_TOKEN")
        .env_remove("OPENAI_API_KEY")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env("NO_PROXY", "*")
        .env("TOKIO_WORKER_THREADS", "2");
    Ok(cmd)
}

fn assert_clap_rejects_removed(home: &Path, args: &[&str]) -> Result<()> {
    let output = codex_cmd(home)?
        .args(args)
        .timeout(Duration::from_secs(15))
        .output()?;
    assert!(
        !output.status.success(),
        "expected removed invocation `codex {}` to fail, stdout={:?} stderr={:?}",
        args.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unrecognized") || stderr.contains("unexpected argument"),
        "expected clap rejection for `codex {}`, got stderr: {stderr}",
        args.join(" "),
    );
    Ok(())
}

fn assert_help_succeeds(home: &Path, args: &[&str]) -> Result<String> {
    let assert = codex_cmd(home)?
        .args(args)
        .timeout(Duration::from_secs(15))
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    assert!(
        !stdout.trim().is_empty(),
        "expected non-empty output for `codex {}`",
        args.join(" "),
    );
    Ok(stdout)
}

fn has_top_level_command(help: &str, name: &str) -> bool {
    help.lines().any(|line| {
        line.trim_start()
            .split_whitespace()
            .next()
            .is_some_and(|tok| tok == name)
    })
}

fn is_compaction_request(request: &Request) -> bool {
    let body = String::from_utf8_lossy(&request.body);
    request.url.path() == "/v1/responses/compact" || body.contains("compaction_trigger")
}

#[test]
fn removed_subcommands_and_flags_are_rejected() -> Result<()> {
    let home = TempDir::new()?;
    assert_clap_rejects_removed(home.path(), &["cloud", "--env", "test"])?;
    assert_clap_rejects_removed(home.path(), &["tcp-tunnel", "--listen", "127.0.0.1:0"])?;
    assert_clap_rejects_removed(
        home.path(),
        &["remote-control", "--remote-control-token", "x"],
    )?;
    assert_clap_rejects_removed(home.path(), &["app-server", "daemon"])?;
    assert_clap_rejects_removed(home.path(), &["debug", "app-server"])?;
    assert_clap_rejects_removed(home.path(), &["--remote", "ws://127.0.0.1:9999"])?;
    Ok(())
}

#[test]
fn retained_cli_help_surfaces_succeed() -> Result<()> {
    let home = TempDir::new()?;
    let root_help = assert_help_succeeds(home.path(), &["--help"])?;
    assert_help_succeeds(home.path(), &["--version"])?;
    assert_help_succeeds(home.path(), &["exec", "--help"])?;
    assert_help_succeeds(home.path(), &["queue", "--help"])?;
    assert_help_succeeds(home.path(), &["mcp", "--help"])?;
    assert_help_succeeds(home.path(), &["plugin", "--help"])?;
    assert_help_succeeds(home.path(), &["login", "--help"])?;
    assert_help_succeeds(home.path(), &["app-server", "--help"])?;
    assert_help_succeeds(home.path(), &["sandbox", "--help"])?;

    assert!(root_help.contains("Usage: omc"));
    assert!(!has_top_level_command(&root_help, "cloud"));
    assert!(has_top_level_command(&root_help, "queue"));
    assert!(!has_top_level_command(&root_help, "tcp-tunnel"));
    assert!(!has_top_level_command(&root_help, "remote-control"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_succeeds_against_local_mock_responses_with_zero_telemetry_calls() -> Result<()> {
    let home = TempDir::new()?;
    let server = responses::start_mock_server().await;
    let body = responses::sse(vec![
        responses::ev_response_created("resp_lightweight_1"),
        responses::ev_assistant_message("msg_lightweight_1", "LIGHTWEIGHT_CLI_OK"),
        responses::ev_completed_with_tokens("resp_lightweight_1", 42),
    ]);
    let mock = responses::mount_sse_once(&server, body).await;
    MockResponsesConfig::new(&server.uri())
        .with_provider_config("supports_websockets = false")
        .write(home.path())?;

    codex_cmd(home.path())?
        .args([
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--color",
            "never",
            "say ok",
        ])
        .timeout(Duration::from_secs(30))
        .assert()
        .success()
        .stdout(contains("LIGHTWEIGHT_CLI_OK"));

    let _req = mock.single_request();
    let all_requests = server
        .received_requests()
        .await
        .expect("wiremock records requests");
    assert_eq!(all_requests.len(), 1);
    assert_eq!(all_requests[0].url.path(), "/v1/responses");
    assert!(!all_requests[0].headers.contains_key("traceparent"));
    assert!(!all_requests[0].headers.contains_key("tracestate"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_triggers_compaction_and_continues_turn_when_prompt_exceeds_limit() -> Result<()> {
    let home = TempDir::new()?;
    let server = responses::start_mock_server().await;
    let first_turn_sse = responses::sse(vec![
        responses::ev_response_created("resp_turn_1"),
        responses::ev_assistant_message("msg_turn_1", "COMPACT_TRIGGERED_OK"),
        responses::ev_completed_with_tokens("resp_turn_1", 500),
    ]);
    let compact_sse = responses::sse(vec![
        responses::ev_response_created("resp_compact_1"),
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "compaction",
                "encrypted_content": "COMPACTED_CHECKPOINT_E2E",
            },
        }),
        responses::ev_completed_with_tokens("resp_compact_1", 20),
    ]);
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mock_calls = std::sync::Arc::clone(&calls);
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(move |_request: &Request| {
            let n = mock_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = if n == 0 {
                first_turn_sse.clone()
            } else {
                compact_sse.clone()
            };
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body)
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/responses/compact"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({
                "output": [{
                    "type": "compaction",
                    "encrypted_content": "COMPACTED_CHECKPOINT_E2E",
                }],
            })),
        )
        .mount(&server)
        .await;
    MockResponsesConfig::new(&server.uri())
        .with_root_config(
            "compact_prompt = \"Summarize context concisely.\"\nmodel_auto_compact_token_limit = 200\nmodel_post_turn_compact_threshold_percent = 50",
        )
        .with_provider_config("supports_websockets = false")
        .write(home.path())?;

    let output = codex_cmd(home.path())?
        .args([
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--color",
            "never",
            "trigger compaction",
        ])
        .timeout(Duration::from_secs(30))
        .assert()
        .success()
        .stdout(contains("COMPACT_TRIGGERED_OK"))
        .get_output()
        .clone();

    let all_requests = server
        .received_requests()
        .await
        .expect("wiremock records requests");
    let paths: Vec<&str> = all_requests.iter().map(|r| r.url.path()).collect();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        all_requests.len() >= 2,
        "expected initial turn + post-turn compaction request, got {} requests: {paths:?}",
        all_requests.len()
    );
    assert!(
        is_compaction_request(&all_requests[1])
            || String::from_utf8_lossy(&all_requests[1].body).contains("Summarize context concisely."),
        "expected second request to be compaction, path={} body_len={}",
        all_requests[1].url.path(),
        all_requests[1].body.len()
    );
    assert!(!stderr.contains("codex-statsig"));
    assert!(!stderr.contains("codex-cloud-client"));
    assert!(!stderr.contains("codex-connectors"));
    assert!(!stderr.contains("codex-feedback"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ignores_codex_home_and_uses_omc_home_config() -> Result<()> {
    let omc_home = TempDir::new()?;
    let poisoned_codex_home = TempDir::new()?;
    std::fs::write(poisoned_codex_home.path().join("config.toml"), "model = [")?;

    let server = responses::start_mock_server().await;
    let body = responses::sse(vec![
        responses::ev_response_created("resp_omc_isolated_1"),
        responses::ev_assistant_message("msg_omc_isolated_1", "OMC_ISOLATED_OK"),
        responses::ev_completed_with_tokens("resp_omc_isolated_1", 12),
    ]);
    let mock = responses::mount_sse_once(&server, body).await;
    MockResponsesConfig::new(&server.uri())
        .with_provider_config("supports_websockets = false")
        .write(omc_home.path())?;

    codex_cmd(omc_home.path())?
        .env("CODEX_HOME", poisoned_codex_home.path())
        .args([
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--color",
            "never",
            "verify omc home isolation",
        ])
        .timeout(Duration::from_secs(30))
        .assert()
        .success()
        .stdout(contains("OMC_ISOLATED_OK"));

    let _req = mock.single_request();
    Ok(())
}
