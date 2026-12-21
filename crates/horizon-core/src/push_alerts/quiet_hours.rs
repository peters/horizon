//! Per-home quiet hours schedule evaluated in an IANA timezone with DST handling.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use super::PushAlertError;

pub const MINUTES_PER_DAY: u16 = 24 * 60;
pub const MAX_TIMEZONE_BYTES: usize = 64;

/// Local wall-clock quiet-hours window during which new alerts defer without dropping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub enabled: bool,
    pub start_minute: u16,
    pub end_minute: u16,
    pub timezone: String,
}

fn valid_timezone_token(tz: &str) -> bool {
    !tz.is_empty()
        && tz.len() <= MAX_TIMEZONE_BYTES
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
}

impl QuietHours {
    /// Converts a `push-target-v1` wire [`horizon_sync_protocol::QuietHours`]
    /// into a validated local [`QuietHours`] schedule.
    ///
    /// # Errors
    ///
    /// Returns [`PushAlertError::InvalidQuietHours`] when enabled with
    /// out-of-range or equal start/end minutes, an unknown/oversized IANA
    /// timezone, or when disabled with malformed non-empty timezone syntax.
    pub fn from_proto(wire: &horizon_sync_protocol::QuietHours) -> Result<Self, PushAlertError> {
        let (start_minute, end_minute) = if wire.enabled {
            (
                u16::try_from(wire.start_minute).map_err(|_| PushAlertError::InvalidQuietHours)?,
                u16::try_from(wire.end_minute).map_err(|_| PushAlertError::InvalidQuietHours)?,
            )
        } else {
            (
                u16::try_from(wire.start_minute).unwrap_or(0),
                u16::try_from(wire.end_minute).unwrap_or(0),
            )
        };
        let qh = Self {
            enabled: wire.enabled,
            start_minute,
            end_minute,
            timezone: wire.timezone.clone(),
        };
        qh.validate()?;
        Ok(qh)
    }

    /// Validate minute bounds and verify the IANA timezone resolves cleanly.
    /// When disabled, allows an empty timezone or validates non-empty timezone syntax
    /// consistently with `horizon-sync-protocol`.
    ///
    /// # Errors
    ///
    /// Returns [`PushAlertError::InvalidQuietHours`] when enabled with out-of-range
    /// or equal start/end minutes, an unknown/oversized timezone name, or when
    /// disabled with malformed non-empty timezone syntax.
    pub fn validate(&self) -> Result<(), PushAlertError> {
        if !self.enabled {
            if !self.timezone.is_empty() && !valid_timezone_token(&self.timezone) {
                return Err(PushAlertError::InvalidQuietHours);
            }
            return Ok(());
        }
        if self.start_minute >= MINUTES_PER_DAY
            || self.end_minute >= MINUTES_PER_DAY
            || self.start_minute == self.end_minute
        {
            return Err(PushAlertError::InvalidQuietHours);
        }
        if !valid_timezone_token(&self.timezone) || TimeZone::get(&self.timezone).is_err() {
            return Err(PushAlertError::InvalidQuietHours);
        }
        Ok(())
    }

    /// Returns `true` when `now_unix_secs` falls inside the configured quiet-hours window.
    #[must_use]
    pub fn is_active(&self, now_unix_secs: u64) -> bool {
        if !self.enabled {
            return false;
        }
        let Ok(secs) = i64::try_from(now_unix_secs) else {
            return false;
        };
        let Ok(tz) = TimeZone::get(&self.timezone) else {
            return false;
        };
        let Ok(ts) = Timestamp::from_second(secs) else {
            return false;
        };
        let local = tz.to_datetime(ts);
        let minute = u16::try_from(i16::from(local.hour()) * 60 + i16::from(local.minute())).unwrap_or(0);
        if self.start_minute < self.end_minute {
            (self.start_minute..self.end_minute).contains(&minute)
        } else {
            minute >= self.start_minute || minute < self.end_minute
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(iso: &str) -> u64 {
        let parsed: Timestamp = iso.parse().expect("iso timestamp");
        u64::try_from(parsed.as_second()).expect("unix secs")
    }

    #[test]
    fn overnight_same_day_and_dst_windows_evaluate_accurately() {
        let overnight = QuietHours {
            enabled: true,
            start_minute: 22 * 60,
            end_minute: 7 * 60,
            timezone: "UTC".into(),
        };
        overnight.validate().expect("valid");
        assert!(!overnight.is_active(ts("2026-06-01T21:59:59Z")));
        assert!(overnight.is_active(ts("2026-06-01T22:00:00Z")));
        assert!(overnight.is_active(ts("2026-06-02T06:59:59Z")));
        assert!(!overnight.is_active(ts("2026-06-02T07:00:00Z")));

        let oslo = QuietHours {
            enabled: true,
            start_minute: 22 * 60,
            end_minute: 7 * 60,
            timezone: "Europe/Oslo".into(),
        };
        oslo.validate().expect("valid oslo");
        // Winter CET (UTC+1): 21:00Z == 22:00 CET (active); 06:00Z == 07:00 CET (inactive).
        assert!(oslo.is_active(ts("2026-01-15T21:00:00Z")));
        assert!(!oslo.is_active(ts("2026-01-16T06:00:00Z")));
        // Summer CEST (UTC+2): 20:00Z == 22:00 CEST (active); 05:00Z == 07:00 CEST (inactive).
        assert!(oslo.is_active(ts("2026-07-15T20:00:00Z")));
        assert!(!oslo.is_active(ts("2026-07-16T05:00:00Z")));

        let same_day = QuietHours {
            enabled: true,
            start_minute: 9 * 60,
            end_minute: 17 * 60,
            timezone: "UTC".into(),
        };
        assert!(!same_day.is_active(ts("2026-06-01T08:59:00Z")));
        assert!(same_day.is_active(ts("2026-06-01T12:00:00Z")));
        assert!(!same_day.is_active(ts("2026-06-01T17:00:00Z")));
    }

    #[test]
    fn rejects_invalid_minutes_and_unknown_timezone() {
        let eq = QuietHours {
            enabled: true,
            start_minute: 600,
            end_minute: 600,
            timezone: "UTC".into(),
        };
        assert_eq!(eq.validate(), Err(PushAlertError::InvalidQuietHours));

        let bad_tz = QuietHours {
            enabled: true,
            start_minute: 60,
            end_minute: 120,
            timezone: "Mars/Olympus".into(),
        };
        assert_eq!(bad_tz.validate(), Err(PushAlertError::InvalidQuietHours));

        let disabled = QuietHours {
            enabled: false,
            start_minute: 9999,
            end_minute: 9999,
            timezone: String::new(),
        };
        assert!(disabled.validate().is_ok());

        let disabled_valid_tz = QuietHours {
            enabled: false,
            start_minute: 9999,
            end_minute: 9999,
            timezone: "Europe/Oslo".into(),
        };
        assert!(disabled_valid_tz.validate().is_ok());

        let disabled_bad_tz = QuietHours {
            enabled: false,
            start_minute: 0,
            end_minute: 0,
            timezone: "bad tz\n".into(),
        };
        assert_eq!(disabled_bad_tz.validate(), Err(PushAlertError::InvalidQuietHours));

        let disabled_oversized_tz = QuietHours {
            enabled: false,
            start_minute: 0,
            end_minute: 0,
            timezone: "A".repeat(MAX_TIMEZONE_BYTES + 1),
        };
        assert_eq!(disabled_oversized_tz.validate(), Err(PushAlertError::InvalidQuietHours));

        let wire_ok = horizon_sync_protocol::QuietHours {
            enabled: true,
            start_minute: 22 * 60,
            end_minute: 7 * 60,
            timezone: "Europe/Oslo".into(),
        };
        assert_eq!(
            QuietHours::from_proto(&wire_ok),
            Ok(QuietHours {
                enabled: true,
                start_minute: 22 * 60,
                end_minute: 7 * 60,
                timezone: "Europe/Oslo".into(),
            })
        );

        let wire_unknown_tz = horizon_sync_protocol::QuietHours {
            enabled: true,
            start_minute: 60,
            end_minute: 120,
            timezone: "Mars/Olympus".into(),
        };
        assert_eq!(
            QuietHours::from_proto(&wire_unknown_tz),
            Err(PushAlertError::InvalidQuietHours)
        );

        let wire_disabled_overflow = horizon_sync_protocol::QuietHours {
            enabled: false,
            start_minute: u32::MAX,
            end_minute: u32::MAX,
            timezone: String::new(),
        };
        assert_eq!(
            QuietHours::from_proto(&wire_disabled_overflow),
            Ok(QuietHours {
                enabled: false,
                start_minute: 0,
                end_minute: 0,
                timezone: String::new(),
            })
        );
    }
}
