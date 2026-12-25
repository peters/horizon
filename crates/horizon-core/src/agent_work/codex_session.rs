//! Which panel a Codex hook belongs to.
//!
//! Codex can run its hooks in a background process that all Codex programs of
//! the user share. That process keeps the environment of the program that
//! started it, so the panel environment of a hook can name another panel. A
//! program of a panel is in the terminal session of that panel, and the
//! background process is not: the session of the program that started the hook
//! shows the panel.

/// Names the terminal session of the panel in the launch line that `shell`
/// reads: `$$` is this shell, which leads the session. A shell that does not
/// read this form gives a launch without the name.
pub(super) fn name_session(shell: &str, args: &mut [String]) {
    if let [flag, line] = args
        && flag == "-ic"
        && crate::agent_auto_mode::reads_checked_words(shell)
    {
        line.insert_str(0, "HORIZON_WORK_SESSION=$$ ");
    }
}

/// Whether the Codex program that started this hook runs in the panel that
/// the environment of the hook names. `session` is the value of
/// [`super::WORK_SESSION_ENV`].
#[must_use]
pub fn codex_hook_is_from_its_panel(session: Option<&str>) -> bool {
    #[cfg(unix)]
    {
        rustix::process::getppid().is_some_and(|codex| runs_in_session(codex, session))
    }
    #[cfg(not(unix))]
    {
        let _ = session;
        false
    }
}

/// A panel that started before Horizon named the session, or through another
/// shell, has no name. Then a controlling terminal shows a program of a panel:
/// the background process has none.
#[cfg(unix)]
fn runs_in_session(codex: rustix::process::Pid, session: Option<&str>) -> bool {
    match session.filter(|session| !session.is_empty()) {
        Some(session) => {
            rustix::process::getsid(Some(codex)).is_ok_and(|actual| actual.as_raw_nonzero().to_string() == session)
        }
        None => u32::try_from(codex.as_raw_nonzero().get())
            .is_ok_and(|pid| crate::process::has_controlling_terminal(pid) == Some(true)),
    }
}

#[cfg(all(test, unix))]
mod tests;
