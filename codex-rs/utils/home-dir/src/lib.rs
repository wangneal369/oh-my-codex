use dirs::home_dir;
use omc_utils_absolute_path::AbsolutePathBuf;
use std::path::PathBuf;

/// Environment variable overriding the OMC configuration root (`~/.omc`).
pub const OMC_HOME_ENV_VAR: &str = "OMC_HOME";
/// Canonical per-user and per-project OMC metadata directory name.
pub const OMC_DIR_NAME: &str = ".omc";
/// Canonical cross-tool shared agents metadata directory name.
pub const AGENTS_DIR_NAME: &str = ".agents";
/// Default filename scanned for AGENTS.md instructions.
pub const DEFAULT_AGENTS_MD_FILENAME: &str = "AGENTS.md";
/// Preferred local override filename for AGENTS.md instructions.
pub const LOCAL_AGENTS_MD_FILENAME: &str = "AGENTS.override.md";
/// Environment variable prefixes blocked from `~/.omc/.env` loading to protect the OMC Isolation Boundary.
pub const ILLEGAL_DOTENV_VAR_PREFIXES: &[&str] = &["CODEX_", "OMC_"];

/// Returns `true` when `key` uses a reserved prefix that `.env` files must not set or override.
pub fn is_illegal_dotenv_var_name(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    ILLEGAL_DOTENV_VAR_PREFIXES
        .iter()
        .any(|prefix| upper.starts_with(prefix))
}

/// Returns the path to the OMC configuration directory, which can be
/// specified by the `OMC_HOME` environment variable. If not set, defaults to
/// `~/.omc`.
///
/// - If `OMC_HOME` is set, the value must exist and be a directory. The
///   value will be canonicalized and this function will Err otherwise.
/// - If `OMC_HOME` is not set, this function does not verify that the
///   directory exists.
pub fn find_codex_home() -> std::io::Result<AbsolutePathBuf> {
    let omc_home_env = std::env::var(OMC_HOME_ENV_VAR)
        .ok()
        .filter(|val| !val.is_empty());
    find_codex_home_from_env(omc_home_env.as_deref())
}

fn find_codex_home_from_env(omc_home_env: Option<&str>) -> std::io::Result<AbsolutePathBuf> {
    // Honor the `OMC_HOME` environment variable when it is set to allow users
    // (and tests) to override the default location without reading Codex's `CODEX_HOME`.
    match omc_home_env {
        Some(val) => {
            let path = PathBuf::from(val);
            let metadata = std::fs::metadata(&path).map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("{OMC_HOME_ENV_VAR} points to {val:?}, but that path does not exist"),
                ),
                _ => std::io::Error::new(
                    err.kind(),
                    format!("failed to read {OMC_HOME_ENV_VAR} {val:?}: {err}"),
                ),
            })?;

            if !metadata.is_dir() {
                Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{OMC_HOME_ENV_VAR} points to {val:?}, but that path is not a directory"),
                ))
            } else {
                let canonical = path.canonicalize().map_err(|err| {
                    std::io::Error::new(
                        err.kind(),
                        format!("failed to canonicalize {OMC_HOME_ENV_VAR} {val:?}: {err}"),
                    )
                })?;
                AbsolutePathBuf::from_absolute_path(canonical)
            }
        }
        None => {
            let mut p = home_dir().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "Could not find home directory",
                )
            })?;
            p.push(OMC_DIR_NAME);
            AbsolutePathBuf::from_absolute_path(p)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OMC_DIR_NAME;
    use super::find_codex_home_from_env;
    use super::is_illegal_dotenv_var_name;
    use dirs::home_dir;
    use omc_utils_absolute_path::AbsolutePathBuf;
    use pretty_assertions::assert_eq;
    use std::fs;
    use std::io::ErrorKind;
    use tempfile::TempDir;

    #[test]
    fn illegal_dotenv_var_filter_blocks_codex_and_omc_prefixes() {
        for blocked in [
            "CODEX_HOME",
            "codex_api_key",
            "OMC_HOME",
            "OMC_SQLITE_HOME",
            "omc_custom_flag",
        ] {
            assert!(is_illegal_dotenv_var_name(blocked), "{blocked} must be blocked");
        }
        for allowed in ["OPENAI_API_KEY", "PATH", "HOME", "MY_OMC_NOTE"] {
            assert!(!is_illegal_dotenv_var_name(allowed), "{allowed} should be allowed");
        }
    }

    #[test]
    fn find_codex_home_env_missing_path_is_fatal() {
        let temp_home = TempDir::new().expect("temp home");
        let missing = temp_home.path().join("missing-codex-home");
        let missing_str = missing
            .to_str()
            .expect("missing codex home path should be valid utf-8");

        let err = find_codex_home_from_env(Some(missing_str)).expect_err("missing OMC_HOME");
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert!(
            err.to_string().contains("OMC_HOME"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn find_codex_home_env_file_path_is_fatal() {
        let temp_home = TempDir::new().expect("temp home");
        let file_path = temp_home.path().join("codex-home.txt");
        fs::write(&file_path, "not a directory").expect("write temp file");
        let file_str = file_path
            .to_str()
            .expect("file codex home path should be valid utf-8");

        let err = find_codex_home_from_env(Some(file_str)).expect_err("file CODEX_HOME");
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert!(
            err.to_string().contains("not a directory"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn find_codex_home_env_valid_directory_canonicalizes() {
        let temp_home = TempDir::new().expect("temp home");
        let temp_str = temp_home
            .path()
            .to_str()
            .expect("temp codex home path should be valid utf-8");

        let resolved = find_codex_home_from_env(Some(temp_str)).expect("valid CODEX_HOME");
        let expected = temp_home
            .path()
            .canonicalize()
            .expect("canonicalize temp home");
        let expected = AbsolutePathBuf::from_absolute_path(expected).expect("absolute home");
        assert_eq!(resolved, expected);
    }

    #[test]
    fn find_codex_home_without_env_uses_default_home_dir() {
        let resolved =
            find_codex_home_from_env(/*omc_home_env*/ None).expect("default OMC_HOME");
        let mut expected = home_dir().expect("home dir");
        expected.push(OMC_DIR_NAME);
        let expected = AbsolutePathBuf::from_absolute_path(expected).expect("absolute home");
        assert_eq!(resolved, expected);
    }
}
