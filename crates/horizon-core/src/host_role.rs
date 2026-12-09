//! The role of the Horizon process that starts a panel: the desktop app, or a
//! headless home that people reach from other devices.

use std::sync::atomic::{AtomicBool, Ordering};

/// Environment variable that tells a panel program the role of its Horizon.
pub const HOST_ROLE_ENV: &str = "HORIZON_HOST_ROLE";

/// Context that an agent session of a headless home receives when it starts.
pub const HOME_SESSION_CONTEXT: &str = "This session runs in a headless Horizon home (`HORIZON_HOST_ROLE=home`). \
The commands, the files and the Shell panels of this Horizon are on this computer, the home. \
The person reads and types through Horizon on another device and does not sit at this computer. \
When the person must run a command or type a secret, tell them to open a Shell panel in Horizon: \
that panel runs on this computer.";

static PROCESS_IS_HOME: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostRole {
    /// The desktop app: the person sits at this computer.
    #[default]
    Desktop,
    /// A headless home (`horizon home run`): the person uses another device.
    Home,
}

impl HostRole {
    /// The role of this process. It is [`HostRole::Desktop`] until
    /// [`mark_process_as_home`] runs.
    #[must_use]
    pub fn current() -> Self {
        if PROCESS_IS_HOME.load(Ordering::Relaxed) {
            Self::Home
        } else {
            Self::Desktop
        }
    }

    /// Reads the role that a Horizon gave in [`HOST_ROLE_ENV`]. An absent or
    /// unknown value gives [`HostRole::Desktop`], which adds no context.
    #[must_use]
    pub fn from_env_value(value: Option<&str>) -> Self {
        match value {
            Some("home") => Self::Home,
            _ => Self::Desktop,
        }
    }

    #[must_use]
    pub const fn env_value(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Home => "home",
        }
    }

    /// The text that tells a new agent session where it runs, when the
    /// default assumption (the person sits at this computer) is wrong.
    #[must_use]
    pub const fn session_context(self) -> Option<&'static str> {
        match self {
            Self::Desktop => None,
            Self::Home => Some(HOME_SESSION_CONTEXT),
        }
    }
}

/// Marks this process as a headless home. Call it before the first panel
/// starts, because a panel reads the role when Horizon builds its environment.
pub fn mark_process_as_home() {
    PROCESS_IS_HOME.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_value_round_trips_and_unknown_values_are_desktop() {
        for role in [HostRole::Desktop, HostRole::Home] {
            assert_eq!(HostRole::from_env_value(Some(role.env_value())), role);
        }
        assert_eq!(HostRole::from_env_value(None), HostRole::Desktop);
        assert_eq!(HostRole::from_env_value(Some("")), HostRole::Desktop);
        assert_eq!(HostRole::from_env_value(Some("HOME")), HostRole::Desktop);
    }

    #[test]
    fn only_a_home_adds_session_context() {
        assert_eq!(HostRole::Desktop.session_context(), None);
        let context = HostRole::Home.session_context().expect("home context");
        assert!(context.contains(HOST_ROLE_ENV));
    }
}
