use crate::SandboxType;
use omc_network_proxy::BlockedRequest;
use omc_protocol::exec_output::ExecToolCallOutput;
use tracing::warn;

#[cfg(unix)]
const EXIT_CODE_SIGNAL_BASE: i32 = 128;

const SANDBOX_DENIED_KEYWORDS: &[(&str, &str)] = &[
    // POSIX / macOS / Linux filesystem errors
    ("operation not permitted", "operation_not_permitted"),
    ("permission denied", "permission_denied"),
    ("read-only file system", "read_only_file_system"),
    ("read-only filesystem", "read_only_file_system"),
    ("failed to write file", "failed_to_write_file"),
    // Windows filesystem / ACL errors
    ("access is denied", "access_denied"),
    // Contextual sandbox policy denials (avoid bare "sandbox" false positives)
    ("seccomp", "policy_denied"),
    ("landlock", "policy_denied"),
    ("sandbox denied", "policy_denied"),
    ("denied by sandbox", "policy_denied"),
    ("denied by the sandbox", "policy_denied"),
    ("blocked by sandbox", "policy_denied"),
    ("blocked by the sandbox", "policy_denied"),
    ("sandbox violation", "policy_denied"),
    ("sandbox policy denied", "policy_denied"),
    ("sandbox policy violation", "policy_denied"),
    ("sandbox-exec:", "policy_denied"),
    ("not permitted by sandbox", "policy_denied"),
    ("disallowed by sandbox", "policy_denied"),
    ("denied by seatbelt", "policy_denied"),
    ("denied by the codex sandbox", "policy_denied"),
    ("denied by the omc sandbox", "policy_denied"),
    ("no permissions", "policy_denied"),
    ("bwrap: creating new namespace failed", "policy_denied"),
    // Simplified Chinese (zh-CN)
    ("拒绝访问", "access_denied"),
    ("权限不够", "permission_denied"),
    ("权限不足", "permission_denied"),
    ("没有权限", "permission_denied"),
    ("不允许的操作", "operation_not_permitted"),
    ("只读文件系统", "read_only_file_system"),
    // Traditional Chinese (zh-TW)
    ("存取被拒", "access_denied"),
    ("拒絕存取", "access_denied"),
    ("權限不足", "permission_denied"),
    ("不允許的操作", "operation_not_permitted"),
    ("唯讀檔案系統", "read_only_file_system"),
    // Japanese (ja)
    ("アクセスが拒否されました", "access_denied"),
    ("許可がありません", "permission_denied"),
    ("許可されていない操作です", "operation_not_permitted"),
    ("読み込み専用ファイルシステムです", "read_only_file_system"),
    // Korean (ko)
    ("액세스가 거부되었습니다", "access_denied"),
    ("허가 거부", "permission_denied"),
    ("명령을 허용하지 않음", "operation_not_permitted"),
    ("읽기 전용 파일 시스템", "read_only_file_system"),
    // German (de)
    ("zugriff verweigert", "access_denied"),
    ("keine berechtigung", "permission_denied"),
    ("die operation ist nicht erlaubt", "operation_not_permitted"),
    // French (fr)
    ("accès refusé", "access_denied"),
    ("permission non accordée", "permission_denied"),
    ("opération non permise", "operation_not_permitted"),
    // Spanish (es)
    ("acceso denegado", "access_denied"),
    ("permiso denegado", "permission_denied"),
    ("operación no permitida", "operation_not_permitted"),
];

const PATH_MARKERS: &[&str] = &[
    "operation not permitted",
    "permission denied",
    "read-only file system",
    "read-only filesystem",
    "access is denied",
    "拒绝访问",
    "权限不够",
    "权限不足",
    "不允许的操作",
    "只读文件系统",
    "存取被拒",
    "拒絕存取",
    "權限不足",
    "不允許的操作",
    "唯讀檔案系統",
    "アクセスが拒否されました",
    "許可がありません",
    "許可されていない操作です",
    "読み込み専用ファイルシステムです",
    "액세스가 거부되었습니다",
    "허가 거부",
    "zugriff verweigert",
    "keine berechtigung",
    "accès refusé",
    "permission non accordée",
    "acceso denegado",
    "permiso denegado",
    "operación no permitida",
];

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

    /// Classify the denial reason and optional denied path for an already-confirmed
    /// sandbox denial, regardless of exit code.
    pub fn from_confirmed_denial_output(exec_output: &'a ExecToolCallOutput) -> Option<Self> {
        filesystem_reason_from_output_any_exit(exec_output).map(|(reason, output)| Self {
            backend: "sandbox",
            reason,
            output: Some(output),
        })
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

    pub fn backend(&self) -> &'static str {
        self.backend
    }

    pub fn reason(&self) -> &'static str {
        self.reason
    }

    pub fn denied_path(&self) -> Option<&str> {
        self.output.and_then(extract_denied_path_from_text)
    }
}

/// An executor that did not report its backend only supports text-based detection.
pub fn is_likely_executor_managed_sandbox_denied(exec_output: &ExecToolCallOutput) -> bool {
    filesystem_reason_from_output(exec_output).is_some()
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
    filesystem_reason_from_output_any_exit(exec_output)
}

fn filesystem_reason_from_output_any_exit(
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
    if let Some(reason) = SANDBOX_DENIED_KEYWORDS
        .iter()
        .find_map(|&(needle, reason)| lower.contains(needle).then_some(reason))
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
            if PATH_MARKERS
                .iter()
                .any(|marker| strip_prefix_case_insensitive(trimmed_after, marker).is_some())
                && let Some(path) = extract_path_prefix(&line[..sep_idx])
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
