//! Commands that change a running link, one per line of text.

use std::fmt;
use std::str::FromStr;

use crate::{LinkProxy, MODEL_VERSION, NetSimError, ProfileName};

/// One command for a running [`LinkProxy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlCommand {
    /// See [`LinkProxy::freeze`].
    Freeze,
    /// See [`LinkProxy::unfreeze`].
    Unfreeze,
    /// See [`LinkProxy::strand`].
    Strand,
    /// See [`LinkProxy::sever_once`].
    Sever,
    /// Report the counters and the state of the link.
    Stats,
    /// See [`LinkProxy::set_profile`].
    Profile(ProfileName),
}

impl ControlCommand {
    /// Runs the command and returns the line that answers it.
    #[must_use]
    pub fn apply(self, proxy: &LinkProxy) -> String {
        match self {
            Self::Freeze => proxy.freeze(),
            Self::Unfreeze => proxy.unfreeze(),
            Self::Strand => proxy.strand(),
            Self::Sever => proxy.sever_once(),
            Self::Stats => {
                let counts = proxy.connection_counts();
                return format!(
                    "ok stats {} live={} stranded={} frozen={} model={MODEL_VERSION}",
                    proxy.stats(),
                    counts.live,
                    counts.stranded,
                    proxy.is_frozen()
                );
            }
            Self::Profile(name) => proxy.set_profile(name.profile()),
        }
        format!("ok {self}")
    }
}

impl fmt::Display for ControlCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Freeze => f.write_str("freeze"),
            Self::Unfreeze => f.write_str("unfreeze"),
            Self::Strand => f.write_str("strand"),
            Self::Sever => f.write_str("sever"),
            Self::Stats => f.write_str("stats"),
            Self::Profile(name) => write!(f, "profile {}", name.as_str()),
        }
    }
}

impl FromStr for ControlCommand {
    type Err = NetSimError;

    fn from_str(line: &str) -> Result<Self, Self::Err> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["freeze"] => Ok(Self::Freeze),
            ["unfreeze"] => Ok(Self::Unfreeze),
            ["strand"] => Ok(Self::Strand),
            ["sever"] => Ok(Self::Sever),
            ["stats"] => Ok(Self::Stats),
            ["profile", name] => Ok(Self::Profile(name.parse()?)),
            _ => Err(NetSimError::UnknownCommand(line.trim().to_owned())),
        }
    }
}

/// Runs one line of text and returns its answer: `ok ...` or `error ...`.
///
/// An empty line has no answer.
#[must_use]
pub fn answer_line(proxy: &LinkProxy, line: &str) -> Option<String> {
    if line.trim().is_empty() {
        return None;
    }
    Some(match line.parse::<ControlCommand>() {
        Ok(command) => command.apply(proxy),
        Err(err) => format!("error {err}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_command_reads_its_own_text() {
        let commands = [
            ControlCommand::Freeze,
            ControlCommand::Unfreeze,
            ControlCommand::Strand,
            ControlCommand::Sever,
            ControlCommand::Stats,
            ControlCommand::Profile(ProfileName::WeakCell),
        ];
        for command in commands {
            let text = command.to_string();
            assert_eq!(text.parse::<ControlCommand>().expect(&text), command);
        }
    }

    #[test]
    fn a_wrong_command_is_a_typed_error() {
        for line in ["", "melt", "freeze now", "profile", "profile clean train"] {
            assert!(matches!(
                line.parse::<ControlCommand>(),
                Err(NetSimError::UnknownCommand(_))
            ));
        }
        assert!(matches!(
            "profile fast".parse::<ControlCommand>(),
            Err(NetSimError::UnknownProfile(name)) if name == "fast"
        ));
    }
}
