//! `horizon home desktops`: the computers whose desktop the devices of this home may open. A home without a window needs
//! the same permission as the Remote Hosts overlay.
use std::io::Write as _;

use horizon_core::{AllowedDesktop, HorizonHome, ManagedTargetId, RemoteHost, RemoteHostStatus};

use super::desktop::foreground_terminal;
use crate::remote_hosts_overlay::sign_in_user;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DesktopsArgs {
    List,
    Allow { computer: String, user: Option<String> },
    Remove { name: String },
}

#[derive(Debug, Default)]
pub(crate) struct DesktopsParse {
    action: Option<String>,
    computer: Option<String>,
    user: Option<String>,
}

impl DesktopsParse {
    pub(crate) fn argument(&mut self, arg: String, args: &mut impl Iterator<Item = String>) -> Result<(), String> {
        let allow = self.action.as_deref() == Some("allow");
        match arg.as_str() {
            "allow" | "remove" if self.action.is_none() => self.action = Some(arg),
            "--user" if allow && self.user.is_none() => self.user = Some(super::next_non_flag_value(args, "--user")?),
            _ if self.action.is_some()
                && self.computer.is_none()
                && !arg.starts_with('-')
                && !arg.trim().is_empty() =>
            {
                self.computer = Some(arg);
            }
            _ => return Err(format!("unexpected argument '{arg}' for 'horizon home desktops'")),
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<DesktopsArgs, String> {
        match (self.action.as_deref(), self.computer) {
            (None, _) => Ok(DesktopsArgs::List),
            (Some("allow"), Some(computer)) => Ok(DesktopsArgs::Allow {
                computer,
                user: self.user,
            }),
            (Some(_), Some(name)) => Ok(DesktopsArgs::Remove { name }),
            (Some(action), None) => Err(format!("horizon home desktops {action} requires a computer")),
        }
    }
}

pub(crate) fn execute_desktops(home: &HorizonHome, args: &DesktopsArgs) -> Result<(), String> {
    match args {
        DesktopsArgs::List => {
            print!("{}", format_desktops(&horizon_core::allowed_desktops(home)));
            Ok(())
        }
        DesktopsArgs::Allow { computer, user } => allow(home, computer, user.as_deref()),
        DesktopsArgs::Remove { name } => {
            let id =
                ManagedTargetId::parse(name).map_err(|_| horizon_core::AllowDesktopError::NotAllowed.to_string())?;
            horizon_core::disallow_desktop(home, &id).map_err(|error| error.to_string())?;
            println!("No device can open the desktop of {name} now.");
            Ok(())
        }
    }
}

fn allow(home: &HorizonHome, computer: &str, user: Option<&str>) -> Result<(), String> {
    // A program must not give this permission for the person.
    if !foreground_terminal() {
        return Err("horizon home desktops allow needs a person at a terminal".into());
    }
    let user_home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let catalog =
        horizon_core::discover_remote_hosts_for_home(user_home.as_deref(), home).map_err(|error| error.to_string())?;
    let host = find_host(&catalog.hosts, computer)?;
    let user = user.map_or_else(|| sign_in_user(&host.ssh_connection), str::to_owned);
    print!("{}", question(&host.label, &user));
    std::io::stdout().flush().map_err(|error| error.to_string())?;
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|error| error.to_string())?;
    if !answer.trim().eq_ignore_ascii_case("y") {
        return Err("nothing is changed".into());
    }
    let id = horizon_core::allow_desktop(home, host, &user).map_err(|error| error.to_string())?;
    println!(
        "Your devices can open the desktop of {} in about one minute.",
        id.as_str()
    );
    Ok(())
}

fn question(label: &str, user: &str) -> String {
    format!(
        "Allow the desktop of {user} on {label}?\n\
         All your devices with full access can then see and control it, also when the screen is locked.\n\
         Allow? [y/N] "
    )
}

/// The label, the address or the first part of the address names a computer. It must name only one.
fn find_host<'a>(hosts: &'a [RemoteHost], computer: &str) -> Result<&'a RemoteHost, String> {
    let named = |host: &&RemoteHost| {
        let target = host.target();
        let short = target.split('.').next().unwrap_or(target);
        [host.label.as_str(), target, short]
            .iter()
            .any(|name| name.eq_ignore_ascii_case(computer))
            || host.ips.iter().any(|ip| ip == computer)
    };
    let mut found = hosts.iter().filter(named);
    match (found.next(), found.next()) {
        (Some(host), None) => Ok(host),
        (Some(_), Some(_)) => Err(format!(
            "more than one computer has the name '{computer}'; use its address"
        )),
        (None, _) => Err(format!("no computer on the network has the name '{computer}'")),
    }
}

fn format_desktops(desktops: &[AllowedDesktop]) -> String {
    if desktops.is_empty() {
        return "No computer is allowed. Use: horizon home desktops allow <computer>\n".into();
    }
    let line = |desktop: &AllowedDesktop| {
        let reach = match desktop.status {
            RemoteHostStatus::Online => "online",
            RemoteHostStatus::Offline => "offline",
            RemoteHostStatus::Unknown => "unknown",
        };
        format!("{}  {reach}\n", desktop.id.as_str())
    };
    desktops.iter().map(line).collect()
}

#[cfg(test)]
mod tests {
    use horizon_core::{RemoteHostSources, SshConnection};

    use super::*;
    use crate::home_cli::{HomeCommand, parse_home_args};

    fn parse(args: &[&str]) -> Result<HomeCommand, String> {
        let mut args = args.iter().map(|arg| (*arg).to_owned()).peekable();
        parse_home_args(&mut args, &mut None)
    }

    fn host(label: &str, address: &str) -> RemoteHost {
        RemoteHost {
            label: label.into(),
            ssh_connection: SshConnection {
                host: address.into(),
                ..SshConnection::default()
            },
            sources: RemoteHostSources::default(),
            status: RemoteHostStatus::Online,
            last_seen_secs: None,
            os: None,
            hostname: None,
            tags: Vec::new(),
            ips: Vec::new(),
            default_folder: None,
            machine_facts: None,
        }
    }

    #[test]
    fn home_desktops_lists_allows_and_removes() {
        let command = |args| Ok(HomeCommand::Desktops(args));
        assert_eq!(parse(&["desktops"]), command(DesktopsArgs::List));
        for (user, args) in [
            (None, &["desktops", "allow", "workshop"][..]),
            (Some("support"), &["desktops", "allow", "workshop", "--user", "support"]),
            (Some("support"), &["desktops", "allow", "--user", "support", "workshop"]),
        ] {
            let computer = "workshop".to_owned();
            let user = user.map(str::to_owned);
            assert_eq!(parse(args), command(DesktopsArgs::Allow { computer, user }));
        }
        let name = "workshop".to_owned();
        assert_eq!(
            parse(&["desktops", "remove", "workshop"]),
            command(DesktopsArgs::Remove { name })
        );
        for args in [
            &["desktops", "allow"][..],
            &["desktops", "remove"],
            &["desktops", "workshop"],
            &["desktops", "--user", "support"],
            &["desktops", "allow", " "],
            &["desktops", "allow", "workshop", "office"],
            &["desktops", "allow", "workshop", "--user"],
            &["desktops", "allow", "workshop", "--yes"],
            &["desktops", "remove", "workshop", "--user", "support"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn a_name_must_select_one_computer() {
        let hosts = [
            host("Workshop", "workshop.example.test"),
            host("lab", "lab.one.example.test"),
            host("lab", "lab.two.example.test"),
        ];
        for name in ["workshop", "WORKSHOP.example.test"] {
            assert_eq!(find_host(&hosts, name).map(|host| host.label.as_str()), Ok("Workshop"));
        }
        assert!(find_host(&hosts, "lab").is_err());
        assert!(find_host(&hosts, "lab.two.example.test").is_ok());
        assert!(find_host(&hosts, "office").is_err());
    }

    #[test]
    fn the_list_has_no_address() {
        let desktop = AllowedDesktop {
            id: ManagedTargetId::parse("workshop").expect("name"),
            host: "workshop.example.test".into(),
            status: RemoteHostStatus::Online,
            last_seen_secs: None,
        };
        assert_eq!(format_desktops(&[desktop]), "workshop  online\n");
        assert!(format_desktops(&[]).contains("desktops allow"));
    }
}
