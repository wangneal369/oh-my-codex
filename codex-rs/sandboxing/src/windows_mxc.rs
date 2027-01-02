//! Prepare the MXC launch command for native Windows sandboxing.

use crate::SandboxExecRequest;
use crate::SandboxTransformError;
use crate::manager::SandboxBackend;
use omc_network_proxy::ManagedNetworkSandboxContext;
use omc_utils_absolute_path::AbsolutePathBuf;
use std::path::Path;

pub(super) struct Mxc<'a> {
    pub(super) sandbox_exe: Option<&'a Path>,
    pub(super) route: Option<&'a ManagedNetworkSandboxContext>,
}

impl SandboxBackend for Mxc<'_> {
    fn prepare(
        &mut self,
        exec: &mut SandboxExecRequest,
        _cwd: &AbsolutePathBuf,
        policy_cwd: &AbsolutePathBuf,
    ) -> Result<(), SandboxTransformError> {
        let exe = self.sandbox_exe.ok_or_else(|| {
            SandboxTransformError::WindowsMxcPreparation("missing Codex executable path".into())
        })?;
        let args =
            omc_mxc_sandbox::create_command_args(omc_mxc_sandbox::CreateMxcCommandArgsParams {
                command: std::mem::take(&mut exec.command),
                permission_profile: &exec.permission_profile,
                sandbox_policy_cwd: policy_cwd,
                managed_network: self.route,
                env: &mut exec.env,
            })
            .map_err(|err| SandboxTransformError::WindowsMxcPreparation(err.to_string()))?;
        exec.command = std::iter::once(exe.to_string_lossy().into_owned())
            .chain(args)
            .collect();
        Ok(())
    }
}
