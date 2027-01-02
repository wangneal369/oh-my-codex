use omc_utils_path::RegularFileMode;
use omc_utils_path::open_regular_file;
use std::io;
use std::path::Path;
use tokio::io::AsyncReadExt;

use crate::fs_helper::FsHelperOpenMode;

pub(crate) async fn open(path: &Path, mode: FsHelperOpenMode) -> io::Result<tokio::fs::File> {
    let mode = match mode {
        FsHelperOpenMode::Read => RegularFileMode::Read,
        FsHelperOpenMode::ReadNoFollow => {
            // Avoid opening known Unix devices. Windows metadata would open a
            // second handle. Both platforms validate the actual read handle.
            #[cfg(unix)]
            if !crate::no_follow::metadata(path).await?.is_file {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "not a regular file",
                ));
            }
            let path = path.to_owned();
            return tokio::task::spawn_blocking(move || {
                crate::no_follow::open_file(&path).map(tokio::fs::File::from_std)
            })
            .await
            .map_err(io::Error::other)?;
        }
        FsHelperOpenMode::Replace => RegularFileMode::Replace,
    };
    open_with_mode(path, mode).await
}

async fn open_with_mode(path: &Path, mode: RegularFileMode) -> io::Result<tokio::fs::File> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        open_regular_file(&path, mode).map(tokio::fs::File::from_std)
    })
    .await
    .map_err(|error| io::Error::other(format!("filesystem task failed: {error}")))?
}

/// Reads a regular UTF-8 file without following a symlink at its final path component.
pub async fn read_sensitive_file_to_string(path: &Path) -> io::Result<String> {
    let mut file = open_with_mode(path, RegularFileMode::ReadNoFollow).await?;
    let mut contents = String::new();
    file.read_to_string(&mut contents).await?;
    Ok(contents)
}

#[cfg(test)]
#[path = "regular_file_tests.rs"]
mod tests;
