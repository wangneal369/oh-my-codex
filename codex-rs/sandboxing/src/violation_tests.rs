use super::*;
use omc_protocol::exec_output::ExecToolCallOutput;
use omc_protocol::exec_output::StreamOutput;
use pretty_assertions::assert_eq;
use std::time::Duration;

fn make_exec_output(
    exit_code: i32,
    stdout: &str,
    stderr: &str,
    aggregated: &str,
) -> ExecToolCallOutput {
    ExecToolCallOutput {
        exit_code,
        stdout: StreamOutput::new(stdout.to_string()),
        stderr: StreamOutput::new(stderr.to_string()),
        aggregated_output: StreamOutput::new(aggregated.to_string()),
        duration: Duration::from_millis(1),
        timed_out: false,
    }
}

#[test]
fn classifies_legacy_denial_keywords() {
    for keyword in [
        "operation not permitted",
        "permission denied",
        "read-only file system",
        "read-only filesystem",
        "seccomp",
        "landlock",
        "failed to write file",
    ] {
        let output = make_exec_output(/*exit_code*/ 1, "", keyword, "");

        assert!(
            SandboxDenial::detect(SandboxType::LinuxSeccomp, &output).is_some(),
            "{keyword}"
        );
        assert!(
            is_likely_executor_managed_sandbox_denied(&output),
            "{keyword}"
        );
    }
}

fn assert_not_denied(text: &str) {
    let output = make_exec_output(/*exit_code*/ 1, text, text, text);
    assert!(
        SandboxDenial::detect(SandboxType::LinuxSeccomp, &output).is_none(),
        "false positive for: {text}"
    );
    assert!(
        SandboxDenial::detect(SandboxType::MacosSeatbelt, &output).is_none(),
        "false positive for: {text}"
    );
    assert!(
        SandboxDenial::detect(SandboxType::WindowsRestrictedToken, &output).is_none(),
        "false positive for: {text}"
    );
    assert!(
        !is_likely_executor_managed_sandbox_denied(&output),
        "false positive for: {text}"
    );
}

fn assert_policy_denied(keyword: &str) {
    let output = make_exec_output(/*exit_code*/ 1, "", keyword, "");
    let denial = SandboxDenial::detect(SandboxType::LinuxSeccomp, &output)
        .unwrap_or_else(|| panic!("expected sandbox policy denial for: {keyword}"));
    assert_eq!(denial.backend, "linux_sandbox");
    assert_eq!(denial.reason(), "policy_denied");
    assert_eq!(denial.denied_path(), None);
    assert!(
        is_likely_executor_managed_sandbox_denied(&output),
        "expected executor-managed denial for: {keyword}"
    );
}

fn assert_denial_classified(sandbox_type: SandboxType, message: &str, expected_reason: &str) {
    let output = make_exec_output(/*exit_code*/ 1, "", message, "");
    let denial = SandboxDenial::detect(sandbox_type, &output)
        .unwrap_or_else(|| panic!("expected denial for: {message}"));
    assert_eq!(denial.reason(), expected_reason, "message={message}");
    assert!(
        is_likely_executor_managed_sandbox_denied(&output),
        "expected executor-managed denial for: {message}"
    );
    let success = make_exec_output(/*exit_code*/ 0, "", message, "");
    assert!(SandboxDenial::detect(sandbox_type, &success).is_none());
    assert!(SandboxDenial::detect(SandboxType::None, &output).is_none());
}

fn assert_denied_path(sandbox_type: SandboxType, message: &str, expected_path: Option<&str>) {
    let output = make_exec_output(/*exit_code*/ 1, "", message, "");
    let denial = SandboxDenial::detect(sandbox_type, &output)
        .unwrap_or_else(|| panic!("expected denial for: {message}"));
    assert_eq!(denial.denied_path(), expected_path, "message={message}");
}

#[test]
fn ignores_bare_sandbox_mentions_in_ordinary_failures() {
    [
        "test sandbox_helper_formats_args ... FAILED",
        "src/sandbox.rs:42: assertion failed: left == right",
        "grep match: configure the sandbox option in docs/config.md",
        "FAILED tests/test_sandbox.py::test_timeout",
        "error[E0308]: mismatched types in omc-sandboxing",
        "command exited while checking sandbox policy fixtures",
    ]
    .into_iter()
    .for_each(assert_not_denied);
}

#[test]
fn normalizes_contextual_policy_keywords_as_policy_denied() {
    [
        "seccomp",
        "landlock",
        "Command denied by sandbox",
        "operation blocked by the sandbox",
        "sandbox violation: write forbidden",
        "sandbox policy denied",
        "sandbox policy violation",
        "sandbox-exec: execvp() failed",
        "not permitted by sandbox",
        "disallowed by sandbox",
        "denied by seatbelt",
        "Network access was denied by the Codex sandbox network proxy.",
        "Network access was denied by the OMC sandbox network proxy.",
        "bwrap: No permissions to create new namespace",
        "bwrap: Creating new namespace failed",
    ]
    .into_iter()
    .for_each(assert_policy_denied);
}

#[test]
fn classifies_windows_and_localized_denial_signatures() {
    let cases = [
        (
            SandboxType::WindowsRestrictedToken,
            "ERROR: Access is denied.",
            "access_denied",
        ),
        (
            SandboxType::WindowsRestrictedToken,
            r"UnauthorizedAccessException: Access to the path 'C:\secret\file.txt' is denied.",
            "access_denied",
        ),
        (
            SandboxType::WindowsRestrictedToken,
            "拒绝访问。",
            "access_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "bash: /etc/shadow: 权限不够",
            "permission_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "写入失败: 权限不足",
            "permission_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "rm: /protected: 不允许的操作",
            "operation_not_permitted",
        ),
        (
            SandboxType::LinuxSeccomp,
            "touch: /ro/file: 只读文件系统",
            "read_only_file_system",
        ),
        (
            SandboxType::WindowsRestrictedToken,
            "存取被拒。",
            "access_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "拒絕存取",
            "access_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "權限不足",
            "permission_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "不允許的操作",
            "operation_not_permitted",
        ),
        (
            SandboxType::LinuxSeccomp,
            "唯讀檔案系統",
            "read_only_file_system",
        ),
        (
            SandboxType::WindowsRestrictedToken,
            "アクセスが拒否されました。",
            "access_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "許可がありません",
            "permission_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "許可されていない操作です",
            "operation_not_permitted",
        ),
        (
            SandboxType::LinuxSeccomp,
            "読み込み専用ファイルシステムです",
            "read_only_file_system",
        ),
        (
            SandboxType::WindowsRestrictedToken,
            "액세스가 거부되었습니다.",
            "access_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "허가 거부",
            "permission_denied",
        ),
        (
            SandboxType::WindowsRestrictedToken,
            "Zugriff verweigert",
            "access_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "Keine Berechtigung",
            "permission_denied",
        ),
        (
            SandboxType::WindowsRestrictedToken,
            "Accès refusé",
            "access_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "Opération non permise",
            "operation_not_permitted",
        ),
        (
            SandboxType::WindowsRestrictedToken,
            "Acceso denegado",
            "access_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "Permiso denegado",
            "permission_denied",
        ),
        (
            SandboxType::LinuxSeccomp,
            "Operación no permitida",
            "operation_not_permitted",
        ),
    ];

    cases
        .into_iter()
        .for_each(|(sandbox_type, message, expected_reason)| {
            assert_denial_classified(sandbox_type, message, expected_reason);
        });
}

#[test]
fn extracts_windows_and_localized_denied_paths() {
    let cases = [
        (
            SandboxType::WindowsRestrictedToken,
            r"C:\workspace\protected.txt: Access is denied.",
            Some(r"C:\workspace\protected.txt"),
        ),
        (
            SandboxType::WindowsRestrictedToken,
            r"C:\workspace\protected.txt - Access is denied.",
            Some(r"C:\workspace\protected.txt"),
        ),
        (
            SandboxType::WindowsRestrictedToken,
            r"Access to the path 'C:\secret\file.txt' is denied.",
            Some(r"C:\secret\file.txt"),
        ),
        (
            SandboxType::WindowsRestrictedToken,
            r"\\server\share\locked.txt: Access is denied.",
            Some(r"\\server\share\locked.txt"),
        ),
        (
            SandboxType::WindowsRestrictedToken,
            r"D:\data\秘密.txt：拒绝访问",
            Some(r"D:\data\秘密.txt"),
        ),
        (
            SandboxType::LinuxSeccomp,
            "cat: /etc/secret: 权限不够",
            Some("/etc/secret"),
        ),
        (
            SandboxType::LinuxSeccomp,
            "rm: /protected/file：不允许的操作",
            Some("/protected/file"),
        ),
        (
            SandboxType::LinuxSeccomp,
            "open: /ro/İ-file: Accès refusé",
            Some("/ro/İ-file"),
        ),
    ];

    cases
        .into_iter()
        .for_each(|(sandbox_type, message, expected_path)| {
            assert_denied_path(sandbox_type, message, expected_path);
        });
}

#[test]
fn shell_errors_require_a_denial_message() {
    const COMMAND_NOT_FOUND: i32 = 127;
    let empty = make_exec_output(/*exit_code*/ 1, "", "", "");
    let missing = make_exec_output(COMMAND_NOT_FOUND, "", "command not found", "");
    let denied = make_exec_output(COMMAND_NOT_FOUND, "", "Permission denied", "");
    let success = make_exec_output(/*exit_code*/ 0, "", "Operation not permitted", "");

    for output in [empty, missing, success] {
        assert!(SandboxDenial::detect(SandboxType::LinuxSeccomp, &output).is_none());
        assert!(!is_likely_executor_managed_sandbox_denied(&output));
    }
    assert!(SandboxDenial::detect(SandboxType::LinuxSeccomp, &denied).is_some());
    assert!(is_likely_executor_managed_sandbox_denied(&denied));
}

#[test]
fn ignores_network_policy_text_on_success() {
    let output = make_exec_output(
        /*exit_code*/ 0,
        "",
        "",
        r#"CODEX_NETWORK_POLICY_DECISION {"decision":"ask","reason":"not_allowed","source":"decider","protocol":"http","host":"google.com","port":80}"#,
    );
    assert!(SandboxDenial::detect(SandboxType::None, &output).is_none());
    assert!(SandboxDenial::detect(SandboxType::LinuxSeccomp, &output).is_none());
}

#[test]
fn classifies_filesystem_violation_with_path() {
    for path in ["/private/tmp/denied", "/private/tmp/\u{130}-denied"] {
        let output = make_exec_output(
            /*exit_code*/ 1,
            "",
            &format!("bash: {path}: Operation not permitted"),
            "",
        );

        let denial =
            SandboxDenial::detect(SandboxType::MacosSeatbelt, &output).expect("sandbox denial");
        assert_eq!(denial.backend, "seatbelt");
        assert_eq!(denial.reason, "operation_not_permitted");
        assert_eq!(denial.denied_path(), Some(path));
    }
}

#[test]
fn classifies_filesystem_violation_from_aggregated_output() {
    const CARGO_FAILURE: i32 = 101;
    let output = make_exec_output(
        CARGO_FAILURE,
        "",
        "",
        "cargo failed: Read-only file system when writing target",
    );

    let denial =
        SandboxDenial::detect(SandboxType::MacosSeatbelt, &output).expect("sandbox denial");
    assert_eq!(denial.reason, "read_only_file_system");
    assert_eq!(denial.denied_path(), None);
}

#[test]
fn extracts_the_path_from_the_first_matching_stream() {
    let output = make_exec_output(
        /*exit_code*/ 1,
        "bash: /private/tmp/denied: Permission denied",
        "unrelated warning",
        "bash: /other: Operation not permitted",
    );

    let denial =
        SandboxDenial::detect(SandboxType::MacosSeatbelt, &output).expect("sandbox denial");
    assert_eq!(denial.reason, "permission_denied");
    assert_eq!(denial.denied_path(), Some("/private/tmp/denied"));
}

#[cfg(unix)]
#[test]
fn classifies_linux_sigsys_exit() {
    let output = make_exec_output(
        /*exit_code*/ EXIT_CODE_SIGNAL_BASE + libc::SIGSYS,
        "",
        "",
        "",
    );

    assert!(!is_likely_executor_managed_sandbox_denied(&output));
    assert!(SandboxDenial::detect(SandboxType::MacosSeatbelt, &output).is_none());
    let denial = SandboxDenial::detect(SandboxType::LinuxSeccomp, &output).expect("seccomp signal");
    assert_eq!(denial.backend, "linux_sandbox");
    assert_eq!(denial.reason, "sigsys");
    assert_eq!(denial.denied_path(), None);
}

#[test]
fn does_not_classify_non_sandbox_mode() {
    let output = make_exec_output(/*exit_code*/ 1, "", "Operation not permitted", "");

    assert!(SandboxDenial::detect(SandboxType::None, &output).is_none());
}

#[test]
fn materializes_owned_details_and_formats_model_diagnostics() {
    let output = make_exec_output(
        /*exit_code*/ 1,
        "",
        "bash: /etc/shadow: Permission denied",
        "bash: /etc/shadow: Permission denied",
    );
    let details = SandboxDenial::detect(SandboxType::LinuxSeccomp, &output)
        .expect("denial")
        .into_details();
    assert_eq!(
        details,
        SandboxDenialDetails {
            backend: "linux_sandbox",
            reason: "permission_denied",
            denied_path: Some("/etc/shadow".to_string()),
        }
    );

    let with_additional = append_sandbox_denial_diagnostic(
        &output.aggregated_output.text,
        Some(&details),
        SandboxDenialRecovery::EscalationWithAdditionalPermissions,
    );
    assert!(with_additional.contains("reason: permission_denied, path: /etc/shadow"));
    assert!(with_additional.contains("with_additional_permissions"));
    assert!(with_additional.contains("require_escalated"));

    let escalation_only = format_sandbox_denial_diagnostic(
        Some(&details),
        SandboxDenialRecovery::EscalationOnly,
    );
    assert!(!escalation_only.contains("with_additional_permissions"));
    assert!(escalation_only.contains("require_escalated"));

    let disallowed = format_sandbox_denial_diagnostic(
        None,
        SandboxDenialRecovery::PolicyDisallowsEscalation,
    );
    assert!(disallowed.contains("reason: policy_denied"));
    assert!(disallowed.contains("escalation prompts are disabled"));
}

#[cfg(unix)]
#[test]
fn preserves_sigsys_reason_across_details_and_diagnostic_formatting() {
    let output = make_exec_output(
        /*exit_code*/ EXIT_CODE_SIGNAL_BASE + libc::SIGSYS,
        "",
        "",
        "",
    );
    let details = SandboxDenial::detect(SandboxType::LinuxSeccomp, &output)
        .expect("seccomp sigsys")
        .into_details();
    assert_eq!(details.reason, "sigsys");
    assert_eq!(details.denied_path, None);

    let diagnostic = append_sandbox_denial_diagnostic(
        &output.aggregated_output.text,
        Some(&details),
        SandboxDenialRecovery::EscalationOnly,
    );
    assert!(diagnostic.starts_with("Sandbox denial diagnostic: command was blocked by the sandbox (reason: sigsys)."));
}

#[test]
fn detects_executor_managed_denial_details_with_path() {
    let output = make_exec_output(
        /*exit_code*/ 1,
        "",
        r"C:\workspace\protected.txt: Access is denied.",
        "",
    );
    let details = detect_executor_managed_sandbox_denial(&output).expect("executor denial");
    assert_eq!(
        details,
        SandboxDenialDetails {
            backend: "executor_managed",
            reason: "access_denied",
            denied_path: Some(r"C:\workspace\protected.txt".to_string()),
        }
    );

    let exit_zero_confirmed = make_exec_output(
        /*exit_code*/ 0,
        "",
        "private command output\nread-only file system",
        "private command output\nread-only file system",
    );
    assert!(!is_likely_executor_managed_sandbox_denied(&exit_zero_confirmed));
    assert_eq!(
        detect_executor_managed_sandbox_denial(&exit_zero_confirmed),
        Some(SandboxDenialDetails {
            backend: "executor_managed",
            reason: "read_only_file_system",
            denied_path: None,
        })
    );
}
