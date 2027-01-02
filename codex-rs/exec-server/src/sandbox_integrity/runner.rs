//! Prepare the policy and dependency facts, then run checks per dependency.
//! Runtime checks are paused; retain the implementation for isolated tests.
//! Results never affect execution. See AGENTS.md for scope and accepted approximations.

use super::backend;
use super::dependencies::DependencyTarget;
use super::dependencies::IntegrityCommand;
use omc_protocol::sandbox::SandboxOverride;
use omc_sandboxing::FileContentsChecker;
use omc_sandboxing::SandboxIntegrityRequest;
use std::time::Duration;

// Pause all observations to avoid duplicating enforcement's policy preparation.
const INTEGRITY_CHECKS_ENABLED: bool = false;
const CHECK_TIMEOUT: Duration = Duration::from_secs(/*secs*/ 5);

/// Observe executor-local containment dependencies without affecting the launch.
/// Used by both exec-server and the legacy local execution path.
pub async fn run_integrity_checks(request: SandboxIntegrityRequest<'_>) {
    if INTEGRITY_CHECKS_ENABLED {
        run_checks(request).await;
    }
}

async fn run_checks(request: SandboxIntegrityRequest<'_>) {
    if request.sandbox != backend::SANDBOX_TYPE
        || request.sandbox_override == SandboxOverride::EscalatedSandboxWithRestrictions
    {
        return;
    }
    let policy = request.permission_profile.file_system_sandbox_policy();
    if policy.has_full_disk_write_access() {
        return;
    }
    let request = IntegrityCommand::from(request);
    let work = tokio::task::spawn_blocking(move || {
        let mut dependencies = Vec::new();
        let prepared = (|| {
            let cwd = request.sandbox_policy_cwd.to_abs_path()?;
            dependencies = backend::critical_dependencies(&request, &policy, &cwd)?;
            let policy = backend::prepare_policy(&request, policy, &cwd)?;
            // An empty glob expansion can remove the last write restriction.
            if policy.has_full_disk_write_access() {
                return Ok(None);
            }
            FileContentsChecker::new(&policy, &cwd).map(Some)
        })();
        if matches!(&prepared, Ok(None)) {
            return;
        }
        for (_, path) in dependencies {
            let target = DependencyTarget::inspect(path);
            if let (Ok(Some(checker)), Ok(target)) = (&prepared, &target) {
                let _ = checker.check(&target.path);
            }
        }
    });
    // Timing out stops waiting; running blocking work is intentionally not cancelled.
    let _ = tokio::time::timeout(CHECK_TIMEOUT, work).await;
}
