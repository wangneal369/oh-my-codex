use crate::SandboxType;
use omc_network_proxy::BlockedRequest;
use omc_protocol::error::SandboxDenialDetails;
use omc_protocol::exec_output::ExecToolCallOutput;
use tracing::warn;

#[cfg(unix)]
const EXIT_CODE_SIGNAL_BASE: i32 = 128;

struct DenialPhrase {
    needle: &'static str,
    reason: &'static str,
    extracts_path: bool,
}

const fn phrase(needle: &'static str, reason: &'static str, extracts_path: bool) -> DenialPhrase {
    DenialPhrase {
        needle,
        reason,
        extracts_path,
    }
}

const DENIAL_PHRASES: &[DenialPhrase] = &[
    // POSIX / macOS / Linux filesystem errors
    phrase("operation not permitted", "operation_not_permitted", true),
    phrase("permission denied", "permission_denied", true),
    phrase("read-only file system", "read_only_file_system", true),
    phrase("read-only filesystem", "read_only_file_system", true),
    phrase("failed to write file", "failed_to_write_file", false),
    // Windows filesystem / ACL errors
    phrase("access is denied", "access_denied", true),
    // Contextual sandbox policy denials (avoid bare "sandbox" false positives)
    phrase("seccomp", "policy_denied", false),
    phrase("landlock", "policy_denied", false),
    phrase("sandbox denied", "policy_denied", false),
    phrase("denied by sandbox", "policy_denied", false),
    phrase("denied by the sandbox", "policy_denied", false),
    phrase("blocked by sandbox", "policy_denied", false),
    phrase("blocked by the sandbox", "policy_denied", false),
    phrase("sandbox violation", "policy_denied", false),
    phrase("sandbox policy denied", "policy_denied", false),
    phrase("sandbox policy violation", "policy_denied", false),
    phrase("sandbox-exec:", "policy_denied", false),
    phrase("not permitted by sandbox", "policy_denied", false),
    phrase("disallowed by sandbox", "policy_denied", false),
    phrase("denied by seatbelt", "policy_denied", false),
    phrase("denied by the codex sandbox", "policy_denied", false),
    phrase("denied by the omc sandbox", "policy_denied", false),
    phrase("no permissions", "policy_denied", false),
    phrase("bwrap: creating new namespace failed", "policy_denied", false),
    // Simplified Chinese (zh-CN)
    phrase("拒绝访问", "access_denied", true),
    phrase("权限不够", "permission_denied", true),
    phrase("权限不足", "permission_denied", true),
    phrase("没有权限", "permission_denied", false),
    phrase("不允许的操作", "operation_not_permitted", true),
    phrase("只读文件系统", "read_only_file_system", true),
    // Traditional Chinese (zh-TW)
    phrase("存取被拒", "access_denied", true),
    phrase("拒絕存取", "access_denied", true),
    phrase("權限不足", "permission_denied", true),
    phrase("不允許的操作", "operation_not_permitted", true),
    phrase("唯讀檔案系統", "read_only_file_system", true),
    // Japanese (ja)
    phrase("アクセスが拒否されました", "access_denied", true),
    phrase("許可がありません", "permission_denied", true),
    phrase("許可されていない操作です", "operation_not_permitted", true),
    phrase("読み込み専用ファイルシステムです", "read_only_file_system", true),
    // Korean (ko)
    phrase("액세스가 거부되었습니다", "access_denied", true),
    phrase("허가 거부", "permission_denied", true),
    phrase("명령을 허용하지 않음", "operation_not_permitted", false),
    phrase("읽기 전용 파일 시스템", "read_only_file_system", false),
    // German (de)
    phrase("zugriff verweigert", "access_denied", true),
    phrase("keine berechtigung", "permission_denied", true),
    phrase("die operation ist nicht erlaubt", "operation_not_permitted", false),
    // French (fr)
    phrase("accès refusé", "access_denied", true),
    phrase("permission non accordée", "permission_denied", true),
    phrase("opération non permise", "operation_not_permitted", false),
    // Spanish (es)
    phrase("acceso denegado", "access_denied", true),
    phrase("permiso denegado", "permission_denied", true),
    phrase("operación no permitida", "operation_not_permitted", true),
];

/// Recovery guidance options rendered in model-facing sandbox denial diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxDenialRecovery {
    /// Escalation prompts are disabled by the active approval policy.
    PolicyDisallowsEscalation,
    /// Escalation is allowed, including `with_additional_permissions` and `require_escalated`.
    EscalationWithAdditionalPermissions,
    /// Escalation is allowed via `require_escalated` only.
    EscalationOnly,
}

/// A likely denial, borrowing the matching stream until the caller opts into diagnostics.
pub struct SandboxDenial<'a> {
    backend: &'static str,
    reason: &'static str,
    output: Option<&'a str>,
}

impl<'a> SandboxDenial<'a> {
    /// Infer a denial without recording output. Shell startup files can also produce
    /// permission errors, so this is a heuristic for deciding whether to offer a retry.
    pub fn detect(sandbox_type: SandboxType, exec_output: &'a ExecToolCallOutput) -> Option<Self> {
        let backend = match sandbox_type {
            SandboxType::None => return None,
            SandboxType::MacosSeatbelt => "seatbelt",
            SandboxType::LinuxSeccomp => "linux_sandbox",
            SandboxType::WindowsRestrictedToken => "windows_sandbox",
            SandboxType::WindowsMxc => "windows_mxc",
        };
        if let Some((reason, output)) = filesystem_reason_from_output(exec_output) {
            return Some(Self {
                backend,
                reason,
                output: Some(output),
            });
        }

        // Only a seccomp SIGSYS is sufficient without a matching message.
        #[cfg(unix)]
        if sandbox_type == SandboxType::LinuxSeccomp
            && exec_output.exit_code == EXIT_CODE_SIGNAL_BASE + libc::SIGSYS
        {
            return Some(Self {
                backend,
                reason: "sigsys",
                output: None,
            });
        }
        None
    }

    /// Record the detected denial only when the caller permits output-derived diagnostics.
    pub fn record(&self) {
        warn!(
            "recorded sandbox violation: resource=filesystem backend={} reason={} path={}",
            self.backend,
            self.reason,
            self.denied_path().unwrap_or("unknown")
        );
    }

    pub fn reason(&self) -> &'static str {
        self.reason
    }

    pub fn denied_path(&self) -> Option<&str> {
        self.output.and_then(extract_denied_path_from_text)
    }

    /// Materialize an owned classification that can travel across error seams without re-parsing.
    pub fn into_details(&self) -> SandboxDenialDetails {
        SandboxDenialDetails {
            backend: self.backend,
            reason: self.reason,
            denied_path: self.denied_path().map(str::to_owned),
        }
    }
}

/// Classify a confirmed executor-reported denial from text when the executor did not
/// supply a local sandbox backend. Because the executor already confirmed the denial,
/// this inspects the output streams even when the wrapped process reported exit code 0.
pub fn detect_executor_managed_sandbox_denial(
    exec_output: &ExecToolCallOutput,
) -> Option<SandboxDenialDetails> {
    let (reason, output) = filesystem_reason_from_output_streams(exec_output)?;
    Some(SandboxDenialDetails {
        backend: "executor_managed",
        reason,
        denied_path: extract_denied_path_from_text(output).map(str::to_owned),
    })
}

/// An executor that did not report its backend only supports text-based heuristic detection.
pub fn is_likely_executor_managed_sandbox_denied(exec_output: &ExecToolCallOutput) -> bool {
    filesystem_reason_from_output(exec_output).is_some()
}

/// Format a structured model-facing sandbox denial diagnostic from owned details.
pub fn format_sandbox_denial_diagnostic(
    denial: Option<&SandboxDenialDetails>,
    recovery: SandboxDenialRecovery,
) -> String {
    let reason = denial.map_or("policy_denied", |details| details.reason);
    let detail = match denial.and_then(|details| details.denied_path.as_deref()) {
        Some(path) => format!("reason: {reason}, path: {path}"),
        None => format!("reason: {reason}"),
    };
    let guidance = match recovery {
        SandboxDenialRecovery::EscalationWithAdditionalPermissions => {
            "Recovery: stay within allowed workspace paths, or retry with sandbox_permissions=\"with_additional_permissions\" (with additional_permissions) or sandbox_permissions=\"require_escalated\" (with justification) if broader access is needed."
        }
        SandboxDenialRecovery::EscalationOnly => {
            "Recovery: stay within allowed workspace paths, or retry with sandbox_permissions=\"require_escalated\" (with justification) if broader access is needed."
        }
        SandboxDenialRecovery::PolicyDisallowsEscalation => {
            "Recovery: escalation prompts are disabled by the current approval policy; stay within allowed workspace paths or ask the user to relax sandbox permissions."
        }
    };
    format!("Sandbox denial diagnostic: command was blocked by the sandbox ({detail}).\n{guidance}")
}

/// Append a formatted sandbox denial diagnostic to model-facing tool output.
pub fn append_sandbox_denial_diagnostic(
    base_output: &str,
    denial: Option<&SandboxDenialDetails>,
    recovery: SandboxDenialRecovery,
) -> String {
    let diagnostic = format_sandbox_denial_diagnostic(denial, recovery);
    if base_output.is_empty() {
        diagnostic
    } else if base_output.ends_with('\n') {
        format!("{base_output}\n{diagnostic}")
    } else {
        format!("{base_output}\n\n{diagnostic}")
    }
}

/// Record a network sandbox violation from a managed-proxy blocked request.
pub fn record_network_sandbox_violation(blocked: &BlockedRequest) {
    warn!(
        "recorded sandbox violation: resource=network backend=managed_network_proxy protocol={} host={} port={:?} reason={} method={:?} mode={:?} client={:?} decision={:?} source={:?}",
        blocked.protocol,
        blocked.host,
        blocked.port,
        blocked.reason,
        blocked.method,
        blocked.mode,
        blocked.client,
        blocked.decision,
        blocked.source
    );
}

fn filesystem_reason_from_output(exec_output: &ExecToolCallOutput) -> Option<(&'static str, &str)> {
    if exec_output.exit_code == 0 {
        return None;
    }
    filesystem_reason_from_output_streams(exec_output)
}

fn filesystem_reason_from_output_streams(
    exec_output: &ExecToolCallOutput,
) -> Option<(&'static str, &str)> {
    [
        exec_output.stderr.text.as_str(),
        exec_output.stdout.text.as_str(),
        exec_output.aggregated_output.text.as_str(),
    ]
    .into_iter()
    .find_map(|section| {
        let lower = section.to_lowercase();
        match_reason_in_lower(&lower).map(|reason| (reason, section))
    })
}

fn match_reason_in_lower(lower: &str) -> Option<&'static str> {
    if let Some(reason) = DENIAL_PHRASES
        .iter()
        .find_map(|entry| lower.contains(entry.needle).then_some(entry.reason))
    {
        return Some(reason);
    }
    if lower.contains("access to the path") && lower.contains("is denied") {
        return Some("access_denied");
    }
    None
}

fn extract_denied_path_from_text(text: &str) -> Option<&str> {
    for line in text.lines() {
        if let Some(path) = extract_dotnet_denied_path(line) {
            return Some(path);
        }

        for (sep_idx, sep) in line.match_indices([':', '：']) {
            let trimmed_after = line[sep_idx + sep.len()..].trim_start();
            if DENIAL_PHRASES.iter().any(|entry| {
                entry.extracts_path
                    && strip_prefix_case_insensitive(trimmed_after, entry.needle).is_some()
            }) && let Some(path) = extract_path_prefix(&line[..sep_idx])
            {
                return Some(path);
            }
        }

        for (sep_idx, sep) in line.match_indices(" - ") {
            let trimmed_after = line[sep_idx + sep.len()..].trim_start();
            if strip_prefix_case_insensitive(trimmed_after, "access is denied").is_some()
                && let Some(path) = extract_path_prefix(&line[..sep_idx])
            {
                return Some(path);
            }
        }
    }

    None
}

fn extract_dotnet_denied_path(line: &str) -> Option<&str> {
    const PREFIX: &str = "access to the path ";
    let after_prefix = line
        .char_indices()
        .find_map(|(idx, _)| strip_prefix_case_insensitive(&line[idx..], PREFIX))?;
    let quote = after_prefix.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let rest = &after_prefix[quote.len_utf8()..];
    let end = rest.find(quote)?;
    let path = &rest[..end];
    let trailing = rest[end + quote.len_utf8()..].trim_start();
    strip_prefix_case_insensitive(trailing, "is denied")?;
    is_path_candidate(path).then_some(path)
}

fn extract_path_prefix(candidate_prefix: &str) -> Option<&str> {
    let candidate = candidate_prefix
        .rsplit_once(": ")
        .or_else(|| candidate_prefix.rsplit_once('：'))
        .map_or(candidate_prefix, |(_, path)| path)
        .trim()
        .trim_matches('"')
        .trim_matches('\'');
    is_path_candidate(candidate).then_some(candidate)
}

fn strip_prefix_case_insensitive<'a>(text: &'a str, needle_lower: &str) -> Option<&'a str> {
    let mut expected = needle_lower.chars();
    let mut next_expected = expected.next()?;
    for (byte_idx, ch) in text.char_indices() {
        for lower in ch.to_lowercase() {
            if lower != next_expected {
                return None;
            }
            match expected.next() {
                Some(n) => next_expected = n,
                None => return text.get(byte_idx + ch.len_utf8()..),
            }
        }
    }
    None
}

fn is_path_candidate(candidate: &str) -> bool {
    candidate.starts_with('/')
        || candidate.starts_with("./")
        || candidate.starts_with("../")
        || candidate.starts_with(r".\")
        || candidate.starts_with(r"..\")
        || candidate.starts_with(r"\\")
        || is_windows_drive_path(candidate)
}

fn is_windows_drive_path(candidate: &str) -> bool {
    let bytes = candidate.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

#[cfg(test)]
#[path = "violation_tests.rs"]
mod tests;
