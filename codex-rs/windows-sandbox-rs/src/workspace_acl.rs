use crate::acl::add_deny_write_ace;
use crate::path_normalization::canonicalize_path;
use anyhow::Result;
use omc_protocol::permissions::PROTECTED_METADATA_PATH_NAMES;
use std::ffi::c_void;
use std::path::Path;

pub fn is_command_cwd_root(root: &Path, canonical_command_cwd: &Path) -> bool {
    canonicalize_path(root) == canonical_command_cwd
}

/// Apply deny-write ACEs to every existing top-level protected metadata directory
/// listed in [`PROTECTED_METADATA_PATH_NAMES`] under `cwd`.
///
/// # Safety
/// Caller must ensure `psid` is a valid SID pointer.
pub unsafe fn protect_workspace_metadata_dirs(cwd: &Path, psid: *mut c_void) -> Result<()> {
    for &subdir in PROTECTED_METADATA_PATH_NAMES {
        let _ = unsafe { protect_workspace_subdir(cwd, psid, subdir) };
    }
    Ok(())
}

unsafe fn protect_workspace_subdir(cwd: &Path, psid: *mut c_void, subdir: &str) -> Result<bool> {
    let path = cwd.join(subdir);
    if path.is_dir() {
        unsafe { add_deny_write_ace(&path, psid) }
    } else {
        Ok(false)
    }
}
