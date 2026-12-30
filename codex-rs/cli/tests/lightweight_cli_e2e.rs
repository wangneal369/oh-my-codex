//! Black-box end-to-end verification for the lightweight local Codex CLI binary.

use anyhow::Result;
use app_test_support::MockResponsesConfig;
use core_test_support::responses;
use predicates::str::contains;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

fn codex_cmd(home: &Path) -> Result<assert_cmd::Command> {
    let mut cmd = assert_cmd::Command::new(codex_utils_cargo_bin::cargo_bin("codex")?);
    cmd.current_dir(home)
        .env("CODEX_HOME", home)
        .env("CODEX_SQLITE_HOME", home)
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

#[test]
fn removed_subcommands_and_flags_are_rejected() -> Result<()> {
    let home = TempDir::new()?;
    // Top-level removed commands (cloud, queue, tcp-tunnel, remote-control) would
    // otherwise parse as the interactive TUI's positional [PROMPT], so pass a
    // subcommand-only flag to prove clap rejects them directly without running a subcommand.
    let removed_invocations: &[&[&str]] = &[
        &["cloud", "--env", "test"],
        &["queue", "--thread", "t-1"],
        &["tcp-tunnel", "--listen", "127.0.0.1:0"],
        &["remote-control", "--remote-control-token", "x"],
        &["app-server", "daemon"],
        &["debug", "app-server"],
        &["--remote", "ws://127.0.0.1:9999"],
    ];

    for args in removed_invocations {
        let output = codex_cmd(home.path())?
            .args(*args)
            .timeout(Duration::from_secs(15))
            .output()?;
        assert!(
            !output.status.success(),
            "expected removed invocation `codex {}` to fail, but stdout={:?} stderr={:?}",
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
    }

    Ok(())
}

#[test]
fn retained_cli_help_surfaces_succeed() -> Result<()> {
    let home = TempDir::new()?;
    let retained_invocations: &[&[&str]] = &[
        &["--help"],
        &["--version"],
        &["exec", "--help"],
        &["mcp", "--help"],
        &["plugin", "--help"],
        &["login", "--help"],
        &["app-server", "--help"],
        &["sandbox", "--help"],
    ];

    for args in retained_invocations {
        let assert = codex_cmd(home.path())?
            .args(*args)
            .timeout(Duration::from_secs(15))
            .assert()
            .success();
        let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
        assert!(
            !stdout.trim().is_empty(),
            "expected non-empty output for `codex {}`",
            args.join(" "),
        );
    }

    // Confirm removed top-level subcommands do not appear in root --help.
    let root_help = codex_cmd(home.path())?
        .arg("--help")
        .timeout(Duration::from_secs(15))
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&root_help.get_output().stdout);
    for removed in ["cloud", "queue", "tcp-tunnel", "remote-control"] {
        assert!(
            !stdout.lines().any(|line| {
                line.trim_start()
                    .split_whitespace()
                    .next()
                    .is_some_and(|tok| tok == removed)
            }),
            "root --help should not advertise removed command `{removed}`:\n{stdout}",
        );
    }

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
    assert_eq!(
        all_requests.len(),
        1,
        "expected only the single Responses API call, got: {all_requests:?}",
    );
    let req = &all_requests[0];
    assert_eq!(req.url.path(), "/v1/responses");
    for banned_header in ["traceparent", "tracestate"] {
        assert!(
            !req.headers.contains_key(banned_header),
            "unexpected telemetry header `{banned_header}` on /v1/responses request",
        );
    }

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_loads_compaction_config_cleanly_without_removed_subsystem_errors() -> Result<()> {
    let home = TempDir::new()?;
    let server = responses::start_mock_server().await;
    let body = responses::sse(vec![
        responses::ev_response_created("resp_compact_cfg_1"),
        responses::ev_assistant_message("msg_compact_cfg_1", "COMPACT_CONFIG_OK"),
        responses::ev_completed_with_tokens("resp_compact_cfg_1", 24),
    ]);
    let mock = responses::mount_sse_once(&server, body).await;

    MockResponsesConfig::new(&server.uri())
        .with_root_config(
            "compact_prompt = \"Summarize context concisely.\"\nmodel_auto_compact_token_limit = 4096",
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
            "ping",
        ])
        .timeout(Duration::from_secs(30))
        .assert()
        .success()
        .stdout(contains("COMPACT_CONFIG_OK"))
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr);
    for removed in ["codex-statsig", "codex-cloud-client", "codex-connectors", "codex-feedback"] {
        assert!(
            !stderr.contains(removed),
            "stderr unexpectedly mentioned removed subsystem `{removed}`: {stderr}",
        );
    }
    let _req = mock.single_request();

    Ok(())
}
