//! The control group that a new holder runs in.
//!
//! A Horizon that runs as a service of a systemd user manager, such as the
//! `horizon-home.service` that `horizon home` writes, shares the control group of
//! that service with every process that it starts. `setsid` leaves the session of
//! Horizon but not its control group, and a stop or restart of a service with the
//! default `KillMode=control-group` ends every process of the group. A holder that
//! must outlive that service therefore starts in a transient scope unit of its own.
//!
//! The unit of Horizon keeps `KillMode=control-group`, so every other process that
//! Horizon starts (shells, browsers, helpers) still ends with the service.

use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// The program that asks the user manager for a transient scope.
const SYSTEMD_RUN: &str = "systemd-run";
/// The prefix of the name of the scope of a holder.
const SCOPE_PREFIX: &str = "horizon-panel-holder";
/// The characters of the socket stem in the name of a scope.
const STEM_IN_NAME: usize = 12;

/// Where a new holder runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Placement {
    /// In the control group of this Horizon. No service of a user manager owns
    /// that group, so no stop of a service ends the holder.
    Inherited,
    /// In a transient scope of the systemd user manager whose service runs this
    /// Horizon.
    UserScope,
}

impl Placement {
    /// The placement of a holder that this process starts.
    pub(super) fn current() -> Self {
        #[cfg(target_os = "linux")]
        {
            std::fs::read_to_string("/proc/self/cgroup").map_or(Self::Inherited, |text| Self::of_cgroup(&text))
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self::Inherited
        }
    }

    /// The placement for the text of `/proc/self/cgroup`: a scope when the
    /// control group is a service below the `user@<uid>.service` of a user
    /// manager. A system service, a scope of a desktop session and a process with
    /// no systemd keep the inherited group.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn of_cgroup(text: &str) -> Self {
        let path = text.lines().find_map(|line| {
            let mut fields = line.splitn(3, ':');
            let (id, controllers, path) = (fields.next()?, fields.next()?, fields.next()?);
            ((id == "0" && controllers.is_empty()) || controllers == "name=systemd").then_some(path)
        });
        let Some(path) = path else {
            return Self::Inherited;
        };
        let mut below_user_manager = false;
        for unit in path.split('/').filter(|unit| !unit.is_empty()) {
            if below_user_manager && unit.ends_with(".service") {
                return Self::UserScope;
            }
            if unit.starts_with("user@") && unit.ends_with(".service") {
                below_user_manager = true;
            }
        }
        Self::Inherited
    }

    /// The command that runs `exe` with `args` in this placement. `stem` names the
    /// socket of the holder, and its start names the scope.
    pub(super) fn command(self, exe: &Path, args: &[&str], stem: &str) -> Command {
        match self {
            Self::Inherited => {
                let mut command = Command::new(exe);
                command.args(args);
                command
            }
            Self::UserScope => {
                let mut command = Command::new(SYSTEMD_RUN);
                command
                    .args(["--user", "--scope", "--quiet", "--collect"])
                    .arg(format!("--unit={}", scope_name(stem)))
                    .arg("--description=Horizon panel holder")
                    .arg("--")
                    .arg(exe)
                    .args(args);
                command
            }
        }
    }
}

/// A unit name that no other scope has: a new holder of the same panel can start
/// while the scope of the holder before it still ends.
fn scope_name(stem: &str) -> String {
    let short = stem.get(..STEM_IN_NAME).unwrap_or(stem);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{SCOPE_PREFIX}-{short}-{nanos:x}.scope")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Placement;

    #[test]
    fn a_service_of_a_user_manager_starts_holders_in_a_scope() {
        let unified = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/horizon-home.service\n";
        assert_eq!(Placement::of_cgroup(unified), Placement::UserScope);
        let hybrid = "12:pids:/user.slice\n1:name=systemd:/user.slice/user-1000.slice/user@1000.service/horizon-home.service\n0::/user.slice/user-1000.slice/user@1000.service/horizon-home.service\n";
        assert_eq!(Placement::of_cgroup(hybrid), Placement::UserScope);
    }

    #[test]
    fn other_control_groups_keep_holders_inherited() {
        for text in [
            "0::/\n",
            "0::/user.slice/user-1000.slice/session-3.scope\n",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-horizon-4242.scope\n",
            "0::/user.slice/user-1000.slice/user@1000.service/init.scope\n",
            "0::/system.slice/actions.runner.service\n",
            "0::/user.slice/user-1000.slice/user@1000.service\n",
            "",
        ] {
            assert_eq!(Placement::of_cgroup(text), Placement::Inherited, "{text:?}");
        }
    }

    #[test]
    fn a_scope_command_runs_the_holder_through_systemd_run_with_its_own_arguments() {
        let command = Placement::UserScope.command(Path::new("/opt/horizon"), &["--panel-holder"], "0123456789abcdef");
        assert_eq!(command.get_program(), "systemd-run");
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[..4], ["--user", "--scope", "--quiet", "--collect"]);
        let unique = args[4]
            .strip_prefix("--unit=horizon-panel-holder-0123456789ab-")
            .and_then(|name| name.strip_suffix(".scope"));
        assert!(
            unique.is_some_and(|time| !time.is_empty() && time.chars().all(|c| c.is_ascii_hexdigit())),
            "{args:?}"
        );
        assert_eq!(args[args.len() - 3..], ["--", "/opt/horizon", "--panel-holder"]);

        let plain = Placement::Inherited.command(Path::new("/opt/horizon"), &["--panel-holder"], "0123456789abcdef");
        assert_eq!(plain.get_program(), "/opt/horizon");
        assert_eq!(plain.get_args().collect::<Vec<_>>(), ["--panel-holder"]);
    }
}
