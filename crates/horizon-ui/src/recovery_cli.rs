//! Offline approval. A reference is a commitment to keys on the replacement device.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead as _, IsTerminal as _, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use horizon_core::sync::{PairingQrMatrix, RecoveryKey};
use horizon_core::{HorizonHome, current_effective_uid};
use zeroize::Zeroizing;

const USAGE: &str = "usage: horizon recovery setup | approve";
const KEY: &str = "signing-key.pk8";
const KEY_ERROR: &str = "Cannot open the private recovery key. Use the original computer and account.";

pub(super) fn run(home: &HorizonHome) -> i32 {
    match run_interactive(home) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    }
}

fn run_interactive(home: &HorizonHome) -> Result<(), &'static str> {
    let mut args = std::env::args_os().skip(2);
    let setup = match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("setup") => true,
        Some("approve") => false,
        _ => return Err(USAGE),
    };
    if args.next().is_some() {
        return Err(USAGE);
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("Run this command in a private, interactive terminal.");
    }
    let dir = if setup {
        home.prepare_private_subdir("recovery")
    } else {
        home.verify_private_subdir("recovery")
    }
    .map_err(|_| KEY_ERROR)?;
    let key = open_key(&dir, setup).map_err(|_| KEY_ERROR)?;
    println!("Trusted computer    {}", key.fingerprint());
    let payload = if setup {
        println!("Scan on your paired device and compare the fingerprint before you confirm.");
        key.setup(now_secs()?)
    } else {
        println!("Use only the reference on your own replacement device.");
        println!("Never enter a reference from a message or from another person.");
        let request = prompt("Reference")?;
        let (count, reference) = request.split_once('-').ok_or("Invalid reference.")?;
        if !matches!(count.as_bytes(), [b'1'..=b'8'])
            || reference.len() != 32
            || !reference.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err("Invalid reference.");
        }
        println!("Homes to recover    {count}");
        println!("Each home will disconnect the old device when it accepts the replacement.");
        if prompt("Type APPROVE to continue")? != "APPROVE" {
            return Err("Recovery cancelled.");
        }
        let approval = key
            .approve(&request.to_ascii_lowercase(), now_secs()?)
            .map_err(|_| "Invalid reference.")?;
        println!("Scan on the replacement device. Check each home there.");
        approval
    };
    let qr = PairingQrMatrix::encode(&payload).map_err(|_| "Cannot make the QR code.")?;
    println!("{}", qr.to_ansi_terminal_blocks(""));
    println!("Valid for up to 10 minutes. Keep this screen private.");
    Ok(())
}

fn prompt(label: &str) -> Result<String, &'static str> {
    const FAILED: &str = "Cannot read the answer.";
    print!("{label} > ");
    io::stdout().flush().map_err(|_| FAILED)?;
    let mut line = String::new();
    io::stdin().lock().take(128).read_line(&mut line).map_err(|_| FAILED)?;
    if !line.ends_with('\n') {
        return Err(FAILED);
    }
    Ok(line.trim().to_owned())
}

fn now_secs() -> Result<u64, &'static str> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| "Check the system clock.")
}

fn open_key(dir: &Path, setup: bool) -> io::Result<RecoveryKey> {
    let path = dir.join(KEY);
    if setup && matches!(path.symlink_metadata(), Err(err) if err.kind() == io::ErrorKind::NotFound) {
        // Publish only a complete key. A concurrent setup must never replace it.
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let data = RecoveryKey::generate().map_err(io::Error::other)?;
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&path).map_err(|err| err.error)?;
        File::open(dir)?.sync_all()?;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != current_effective_uid()
        || metadata.mode() & 0o077 != 0
        || metadata.len() > 256
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut data = Zeroizing::new(Vec::with_capacity(257));
    file.take(257).read_to_end(&mut data)?;
    RecoveryKey::load(&data).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    #[test]
    fn sync_recovery_setup_reuses_the_private_key_and_approve_never_creates_one() {
        let dir = tempfile::tempdir().expect("private folder");
        assert!(open_key(dir.path(), false).is_err());
        let fingerprint = open_key(dir.path(), true).expect("setup").fingerprint();
        for setup in [true, false] {
            assert_eq!(open_key(dir.path(), setup).expect("read").fingerprint(), fingerprint);
        }
        let path = dir.path().join(KEY);
        assert_eq!(path.metadata().expect("key").mode() & 0o777, 0o600);
        fs::set_permissions(&path, Permissions::from_mode(0o644)).expect("make unsafe");
        assert!(open_key(dir.path(), true).is_err());
        fs::write(&path, b"incomplete").expect("damage");
        fs::set_permissions(&path, Permissions::from_mode(0o600)).expect("make private");
        assert!(open_key(dir.path(), true).is_err());
        assert_eq!(fs::read(path).expect("preserved"), b"incomplete");
    }

    #[test]
    fn sync_recovery_never_follows_a_link_to_a_signing_key() {
        let dir = tempfile::tempdir().expect("private folder");
        let target = tempfile::tempdir().expect("target");
        open_key(target.path(), true).expect("setup");
        symlink(target.path().join(KEY), dir.path().join(KEY)).expect("link");
        for setup in [true, false] {
            assert!(open_key(dir.path(), setup).is_err());
        }
    }
}
