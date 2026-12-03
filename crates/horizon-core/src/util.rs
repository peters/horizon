//! Small shared helpers with no more specific module.

use std::borrow::Cow;
#[cfg(test)]
use std::path::{Path, PathBuf};

/// A program that ends at once with success, for a test that must start no
/// shell, no ssh and no kill command.
///
/// The path exists on Linux and on macOS: macOS keeps `true` in `/usr/bin`, and
/// a smaller Linux keeps it in `/bin`.
#[cfg(test)]
#[must_use]
pub(crate) fn stand_in_program() -> &'static str {
    ["/usr/bin/true", "/bin/true"]
        .into_iter()
        .find(|candidate| Path::new(candidate).exists())
        .unwrap_or("/usr/bin/true")
}

/// Writes `body` as the executable script `name` of `folder`, for a test that
/// answers with a stand-in program instead of a program of the system.
///
/// A `/bin/sh` child writes the file so no write descriptor is open in this
/// process, avoiding `ETXTBSY` races with parallel test threads that fork.
///
/// # Errors
///
/// Returns the error of the write or of the permissions of the file.
#[cfg(test)]
pub(crate) fn stand_in_program_in(folder: &Path, name: &str, body: &str) -> std::io::Result<PathBuf> {
    use std::io::Write as _;

    let path = folder.join(name);
    let first_line = if body.starts_with("#!") { "" } else { "#!/bin/sh\n" };
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(&path)
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    let written = match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(format!("{first_line}{body}\n").as_bytes()),
        None => Ok(()),
    };
    let status = child.wait()?;
    written?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "the shell that wrote `{}` ended with {status}",
            path.display()
        )));
    }
    Ok(path)
}

/// Starts one program and retries while the kernel answers `ExecutableFileBusy`.
///
/// In parallel tests, another thread's `fork` can briefly inherit a write
/// descriptor to a freshly written script until its `exec`, causing `ETXTBSY`.
///
/// # Errors
///
/// Returns the error of the last try.
#[doc(hidden)]
pub fn spawn_stand_in<T>(mut start: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    const STAND_IN_ATTEMPTS: usize = 200;
    const STAND_IN_RETRY: std::time::Duration = std::time::Duration::from_millis(10);

    let mut attempt = 1;
    loop {
        match start() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < STAND_IN_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(STAND_IN_RETRY);
            }
            answer => return answer,
        }
    }
}

/// Caps `value` at `max_chars` characters, ending a truncated result with an
/// ellipsis that counts toward the budget. Borrows when nothing is cut.
///
/// The cut is character-based: byte-indexed slicing would panic whenever a
/// multi-byte character straddling the cut point. This is the canonical
/// implementation; the UI re-exports it as `crate::text::truncate_chars`.
#[must_use]
pub fn truncate_chars(value: &str, max_chars: usize) -> Cow<'_, str> {
    if max_chars == 0 {
        return Cow::Borrowed(if value.is_empty() { value } else { "" });
    }

    let mut ellipsis_at = 0;
    for (char_index, (byte_index, _)) in value.char_indices().enumerate() {
        if char_index + 1 == max_chars {
            ellipsis_at = byte_index;
        } else if char_index + 1 > max_chars {
            let mut truncated = String::with_capacity(ellipsis_at + '…'.len_utf8());
            truncated.push_str(&value[..ellipsis_at]);
            truncated.push('…');
            return Cow::Owned(truncated);
        }
    }

    Cow::Borrowed(value)
}

#[cfg(test)]
mod tests {
    use super::truncate_chars;

    #[test]
    fn truncate_chars_keeps_short_values_untouched() {
        assert_eq!(truncate_chars("build", 8), "build");
        assert_eq!(truncate_chars("exactly8", 8), "exactly8");
    }

    #[test]
    fn truncate_chars_caps_at_budget_including_ellipsis() {
        let truncated = truncate_chars("docker compose up", 8);

        assert_eq!(truncated, "docker …");
        assert_eq!(truncated.chars().count(), 8);
    }

    #[test]
    fn truncate_chars_honors_tiny_budgets() {
        assert_eq!(truncate_chars("abc", 0), "");
        assert_eq!(truncate_chars("abc", 1), "…");
        assert_eq!(truncate_chars("", 0), "");
    }

    #[test]
    fn truncate_chars_counts_characters_not_bytes() {
        assert_eq!(truncate_chars("blåbærsyltetøy", 6), "blåbæ…");
    }
}
