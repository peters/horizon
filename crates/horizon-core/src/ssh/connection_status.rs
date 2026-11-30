#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshConnectionStatus {
    Connecting,
    /// Link was lost and Horizon is waiting to reattach the panel's `tmux` session.
    Reconnecting,
    Connected,
    Disconnected,
}

const NUMBERED_FROM_ATTEMPT: u32 = 3;

impl SshConnectionStatus {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting...",
            Self::Reconnecting => "Reconnecting",
            Self::Connected => "Connected",
            Self::Disconnected => "Disconnected",
        }
    }

    #[must_use]
    pub fn reconnecting_label(attempt: u32) -> Option<String> {
        (attempt >= NUMBERED_FROM_ATTEMPT).then(|| format!("{} ({attempt})", Self::Reconnecting.label()))
    }
}

#[cfg(test)]
mod tests {
    use super::SshConnectionStatus;

    #[test]
    fn reconnecting_numbers_attempts_starting_at_three() {
        assert_eq!(SshConnectionStatus::reconnecting_label(0), None);
        assert_eq!(SshConnectionStatus::reconnecting_label(1), None);
        assert_eq!(SshConnectionStatus::reconnecting_label(2), None);
        assert_eq!(
            SshConnectionStatus::reconnecting_label(3).as_deref(),
            Some("Reconnecting (3)")
        );
    }
}
