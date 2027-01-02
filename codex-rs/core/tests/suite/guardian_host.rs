//! Shared hosted worker and root evidence provider for Guardian integration tests.
use omc_core::AgentExecutionGuard;
use omc_core::AgentGuardianContext;
use omc_core::AgentRuntimeOwnership;
use omc_core::AgentTurnAdmission;
use omc_core::AgentTurnAdmissionRequest;
use omc_core::GuardianRootEvidence;
use omc_core::GuardianRootSnapshot;
use omc_core::InheritedSessionId;
use omc_core::StartThreadOptions;
use omc_protocol::AgentPath;
use omc_protocol::error::CodexErr;
use omc_protocol::error::Result as CodexResult;
use omc_protocol::protocol::SessionSource;
use futures::future::BoxFuture;
use std::sync::Arc;
use std::sync::Mutex;
use tokio::sync::Notify;

#[derive(Clone, Copy)]
pub(super) enum HostRead {
    Current,
    Unavailable,
    #[cfg(not(target_os = "windows"))]
    Reloaded,
    #[cfg(not(target_os = "windows"))]
    Stalled,
}

pub(super) struct HostGuardianContext {
    evidence: GuardianRootEvidence,
    worker_path: AgentPath,
    pub(super) read: Mutex<HostRead>,
    pub(super) unavailable_read: Notify,
    #[cfg(not(target_os = "windows"))]
    pub(super) stalled: Notify,
}

impl AgentGuardianContext for HostGuardianContext {
    fn root_snapshot(&self) -> BoxFuture<'_, CodexResult<GuardianRootSnapshot>> {
        Box::pin(async move {
            let snapshot = self.evidence.project(&self.worker_path)?;
            let read = *self.read.lock().expect("host read mode");
            match read {
                HostRead::Current => {}
                HostRead::Unavailable => {
                    self.unavailable_read.notify_one();
                    return Err(CodexErr::Fatal("root context unavailable".into()));
                }
                // Keep every counter unchanged across a root reload.
                #[cfg(not(target_os = "windows"))]
                HostRead::Reloaded => {
                    let mut snapshot = snapshot;
                    snapshot.authorization_version.root_runtime_id = Some([1; 16]);
                    return Ok(snapshot);
                }
                #[cfg(not(target_os = "windows"))]
                HostRead::Stalled => {
                    // A concurrent startup prewarm must not release the review gate.
                    if omc_guardian_reviewer::root_evidence_limits().is_some() {
                        self.stalled.notify_one();
                        std::future::pending::<()>().await;
                    }
                }
            }
            Ok(snapshot)
        })
    }
}

struct AllowAdmission;

impl AgentTurnAdmission for AllowAdmission {
    fn admit_turn(
        &self,
        _request: AgentTurnAdmissionRequest,
    ) -> BoxFuture<'_, CodexResult<AgentExecutionGuard>> {
        Box::pin(async { Ok(AgentExecutionGuard::new(())) })
    }
}

impl HostGuardianContext {
    pub(super) fn install(
        options: &mut StartThreadOptions,
        evidence: GuardianRootEvidence,
    ) -> Arc<Self> {
        let context = Arc::new(HostGuardianContext {
            evidence,
            worker_path: AgentPath::try_from("/root/worker").expect("worker path"),
            read: Mutex::new(HostRead::Current),
            unavailable_read: Notify::new(),
            #[cfg(not(target_os = "windows"))]
            stalled: Notify::new(),
        });
        let admission: Arc<dyn AgentTurnAdmission> = Arc::new(AllowAdmission);
        options.session_source = Some(SessionSource::Custom("host".into()));
        options
            .thread_extension_init
            .insert(InheritedSessionId(context.evidence.root_thread_id.into()));
        options
            .thread_extension_init
            .insert(AgentRuntimeOwnership::Host);
        options.thread_extension_init.insert(admission);
        options
            .thread_extension_init
            .insert(context.clone() as Arc<dyn AgentGuardianContext>);
        context
    }
}
