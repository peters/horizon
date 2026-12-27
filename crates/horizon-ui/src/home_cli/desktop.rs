//! One invocation can share one Wayland output. A service or restart never inherits the selection.

use std::ffi::OsString;
use std::io::IsTerminal as _;

pub(super) fn parse_output(selected: &mut Option<String>, output: String) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("--share-desktop is available only on Linux".into());
    }
    if selected.is_some() {
        return Err("select only one output with --share-desktop".into());
    }
    if !output
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("--share-desktop requires the exact Wayland output name".into());
    }
    *selected = Some(output);
    Ok(())
}

pub(crate) fn foreground_terminal() -> bool {
    std::io::stderr().is_terminal()
        && rustix::termios::tcgetpgrp(std::io::stdin()).is_ok_and(|group| group == rustix::process::getpgrp())
}

pub(super) fn check_session() -> Result<(), String> {
    if !foreground_terminal() {
        return Err("--share-desktop requires a foreground terminal for input and diagnostics".into());
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|name| name.is_empty())
        || std::env::var_os("WAYLAND_SOCKET").is_some()
    {
        return Err("--share-desktop requires WAYLAND_DISPLAY and no inherited WAYLAND_SOCKET".into());
    }
    Ok(())
}

pub(super) fn restart_args(mut args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut retained = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--share-desktop" {
            let _ = args.next();
        } else {
            retained.push(arg);
        }
    }
    retained
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home_cli::HomeCommand;

    fn parse(args: &[&str]) -> Result<HomeCommand, String> {
        let mut args = args.iter().map(|arg| (*arg).to_owned()).peekable();
        crate::home_cli::parse_home_args(&mut args, &mut None)
    }

    #[test]
    fn sync_desktop_share_requires_one_exact_output_on_linux_home_run() {
        let share = parse(&["run", "--share-desktop", "eDP-1"]);
        if cfg!(target_os = "linux") {
            assert!(matches!(
                share,
                Ok(HomeCommand::Run { share_desktop: Some(output), .. }) if output == "eDP-1"
            ));
        } else {
            assert!(share.is_err());
        }
        for args in [
            &["--share-desktop", "DP-1"][..],
            &["--no-service", "run", "--share-desktop", "DP-1"],
            &["code", "--share-desktop", "DP-1"],
            &["run", "--share-desktop"],
            &["run", "--share-desktop", ""],
            &["run", "--share-desktop", " "],
            &["run", "--share-desktop", "DP-1", "--no-service"],
            &["run", "--share-desktop", "*"],
            &["run", "--share-desktop", "DP-1", "--share-desktop", "DP-2"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn sync_desktop_share_is_removed_on_restart() {
        let args = ["home", "run", "--share-desktop", "DP-1", "--port", "9292"];
        let retained = restart_args(args.into_iter().map(OsString::from));
        assert_eq!(retained, ["home", "run", "--port", "9292"].map(OsString::from));
    }
}
