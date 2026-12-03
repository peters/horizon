use std::io::Write as _;
use std::path::{Path, PathBuf};

use horizon_sync_protocol::validate_token_format;
use zeroize::Zeroizing;

use super::homes::validate_home_id;
use crate::config::Config;
use crate::error::{Error, Result};

const HOME_TOKEN_FILE_PREFIX: &str = "sync-home-token-";

impl Config {
    /// # Errors
    /// Returns [`Error::State`] if the token file is a symlink, has unsafe permissions, or fails validation.
    pub fn read_sync_token(root: &Path, is_pub: bool) -> Result<Option<Zeroizing<String>>> {
        let (env_var, fname) = token_spec(is_pub);
        Self::read_named_sync_token(root, fname, Some(env_var))
    }

    pub(crate) fn read_named_sync_token(
        root: &Path,
        fname: &str,
        env_var: Option<&str>,
    ) -> Result<Option<Zeroizing<String>>> {
        let path = checked_token_path(root, fname)?;
        if let Some(var) = env_var
            && let Ok(raw_env) = std::env::var(var)
        {
            let env_z = Zeroizing::new(raw_env);
            let trimmed = env_z.trim();
            if !trimmed.is_empty() {
                validate_token_format(trimmed).map_err(|e| Error::State(format!("invalid {var}: {e}")))?;
                return Ok(Some(Zeroizing::new(trimmed.to_string())));
            }
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::Io(e)),
        };
        let regular = !meta.file_type().is_symlink() && meta.file_type().is_file();
        #[cfg(unix)]
        let mode_ok = std::os::unix::fs::MetadataExt::mode(&meta).trailing_zeros() >= 6;
        #[cfg(not(unix))]
        let mode_ok = true;
        if !regular || !mode_ok {
            return Err(Error::State(format!("unsafe sync token file '{}'", path.display())));
        }
        let raw = Zeroizing::new(std::fs::read_to_string(&path)?);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        validate_token_format(trimmed).map_err(|e| Error::State(format!("invalid sync token: {e}")))?;
        Ok(Some(Zeroizing::new(trimmed.to_string())))
    }

    /// # Errors
    /// Returns [`Error::State`] or [`Error::Io`] if validation, permissions, or atomic replacement fails.
    pub fn write_sync_token(root: &Path, is_pub: bool, token: &str) -> Result<()> {
        Self::write_named_sync_token(root, token_spec(is_pub).1, token)
    }

    pub(crate) fn write_named_sync_token(root: &Path, fname: &str, token: &str) -> Result<()> {
        let clean = token.trim();
        validate_token_format(clean).map_err(|e| Error::State(format!("invalid sync token: {e}")))?;
        let path = checked_token_path(root, fname)?;
        if !root.exists() {
            std::fs::create_dir_all(root)?;
            #[cfg(unix)]
            std::fs::set_permissions(root, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        }
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink() || m.is_dir()) {
            return Err(Error::State(format!("unsafe sync token target '{}'", path.display())));
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let (pid, ns) = (std::process::id(), now.map_or(0, |d| d.as_nanos()));
        let tmp = root.join(format!(".{fname}.tmp.{pid}.{ns}"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut file = opts.open(&tmp)?;
        let write_res = (|| -> std::io::Result<()> {
            file.write_all(clean.as_bytes())?;
            file.sync_all()?;
            #[cfg(unix)]
            std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            std::fs::rename(&tmp, &path)
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Io(err));
        }
        Ok(())
    }

    /// # Errors
    /// Returns [`Error::State`] or [`Error::Io`] if `root` is unsafe or removal fails.
    pub fn delete_sync_token(root: &Path, is_pub: bool) -> Result<()> {
        Self::delete_named_sync_token(root, token_spec(is_pub).1)
    }

    pub(crate) fn delete_named_sync_token(root: &Path, fname: &str) -> Result<()> {
        match std::fs::remove_file(checked_token_path(root, fname)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::Io(e)),
        }
    }

    /// Build the private per-home token filename (`sync-home-token-<home_id>`) after
    /// validating `home_id` as a strict sync identifier with zero path-traversal characters.
    ///
    /// # Errors
    /// Returns [`Error::State`] if `home_id` is empty, oversized, or contains unsafe characters.
    pub fn sync_home_token_filename(home_id: &str) -> Result<String> {
        validate_home_id(home_id).map_err(|e| Error::State(format!("invalid sync home_id: {e}")))?;
        Ok(format!("{HOME_TOKEN_FILE_PREFIX}{home_id}"))
    }

    /// Read the private `0600` bearer token for a saved home (`sync-home-token-<home_id>`).
    ///
    /// # Errors
    /// Returns [`Error::State`] or [`Error::Io`] if `home_id` is invalid, the file is a symlink
    /// or has widened permissions, or the stored token fails format validation.
    pub fn read_home_sync_token(root: &Path, home_id: &str) -> Result<Option<Zeroizing<String>>> {
        let fname = Self::sync_home_token_filename(home_id)?;
        Self::read_named_sync_token(root, &fname, None)
    }

    /// Atomically write the private `0600` bearer token for a saved home (`sync-home-token-<home_id>`).
    ///
    /// # Errors
    /// Returns [`Error::State`] or [`Error::Io`] if `home_id` or `token` is invalid, `root` or the
    /// target path is a symlink, or atomic file replacement fails.
    pub fn write_home_sync_token(root: &Path, home_id: &str, token: &str) -> Result<()> {
        let fname = Self::sync_home_token_filename(home_id)?;
        Self::write_named_sync_token(root, &fname, token)
    }

    /// Delete the private `0600` bearer token file for a saved home (`sync-home-token-<home_id>`).
    ///
    /// # Errors
    /// Returns [`Error::State`] or [`Error::Io`] if `home_id` or `root` is unsafe or removal fails.
    pub fn delete_home_sync_token(root: &Path, home_id: &str) -> Result<()> {
        let fname = Self::sync_home_token_filename(home_id)?;
        Self::delete_named_sync_token(root, &fname)
    }
}

const fn token_spec(is_pub: bool) -> (&'static str, &'static str) {
    [
        ("HORIZON_SYNC_TOKEN", "sync-bearer-token"),
        ("HORIZON_SYNC_NODE_TOKEN", "sync-node-token"),
    ][is_pub as usize]
}

fn checked_token_path(root: &Path, fname: &str) -> Result<PathBuf> {
    let sym = std::fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink());
    if root.as_os_str().is_empty()
        || sym
        || fname.is_empty()
        || fname == "."
        || fname.contains("..")
        || fname.contains(['/', '\\', '\0'])
    {
        return Err(Error::State("invalid or symlinked sync horizon_root".into()));
    }
    Ok(root.join(fname))
}
