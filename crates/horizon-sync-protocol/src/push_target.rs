//! Wire validation bounds for the `push-target-v1` capability messages.

use crate::{
    MAX_ID_BYTES, ProtocolValidationError as Invalid, PushAlertCommand, PushAlertCommandKind, PushAlertSnoozeEntry,
    PushAlertState, PushAlertUnhandledEntry, PushSnoozeScopeKind, PushTargetClear, PushTargetRegister, QuietHours,
    validate_sync_id,
};

pub const CAPABILITY_PUSH_TARGET_V1: &str = "push-target-v1";
pub const MAX_PUSH_RELAY_URL_BYTES: usize = 256;
pub const PUSH_SEALING_KEY_BYTES: usize = 32;
pub const MAX_QUIET_HOURS_TIMEZONE_BYTES: usize = 64;
pub const MINUTES_PER_DAY: u32 = 24 * 60;
pub const MAX_PUSH_STATE_ITEMS: usize = 256;
/// Maximum allowed snooze horizon (30 days in seconds).
pub const MAX_PUSH_SNOOZE_SECS: u64 = 30 * 24 * 3600;

fn valid_timezone_token(tz: &str) -> bool {
    !tz.is_empty()
        && tz.len() <= MAX_QUIET_HOURS_TIMEZONE_BYTES
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
}

fn valid_https_url(url: &str) -> bool {
    url.len() <= MAX_PUSH_RELAY_URL_BYTES
        && url.starts_with("https://")
        && url.len() > "https://".len()
        && url
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'\''))
}

fn valid_scope(kind: i32, scope_id: &str, field: &'static str) -> Result<(), Invalid> {
    match PushSnoozeScopeKind::try_from(kind) {
        Ok(PushSnoozeScopeKind::Prompt | PushSnoozeScopeKind::Panel) => {
            validate_sync_id(scope_id, field)?;
            Ok(())
        }
        Ok(PushSnoozeScopeKind::Home) => scope_id.is_empty().then_some(()).ok_or(Invalid::InvalidPayload(field)),
        Ok(PushSnoozeScopeKind::Unspecified) | Err(_) => Err(Invalid::InvalidPayload(field)),
    }
}

impl QuietHours {
    /// # Errors
    /// Returns [`Invalid::InvalidPayload`] if enabled quiet hours have invalid minutes or timezone syntax.
    pub fn validate(&self) -> Result<(), Invalid> {
        if !self.enabled {
            if !self.timezone.is_empty() && !valid_timezone_token(&self.timezone) {
                return Err(Invalid::InvalidPayload("quiet_hours.timezone"));
            }
            return Ok(());
        }
        if self.start_minute >= MINUTES_PER_DAY
            || self.end_minute >= MINUTES_PER_DAY
            || self.start_minute == self.end_minute
        {
            return Err(Invalid::InvalidPayload("quiet_hours.minutes"));
        }
        if !valid_timezone_token(&self.timezone) {
            return Err(Invalid::InvalidPayload("quiet_hours.timezone"));
        }
        Ok(())
    }
}

impl PushTargetRegister {
    /// # Errors
    /// Returns [`Invalid`] when identifiers, relay URL, sealing key length, or quiet hours are out of bounds.
    pub fn validate(&self) -> Result<(), Invalid> {
        validate_sync_id(&self.node_id, "push_target_register.node_id")?;
        validate_sync_id(&self.relay_device_id, "push_target_register.relay_device_id")?;
        validate_sync_id(&self.home_id, "push_target_register.home_id")?;
        if !valid_https_url(&self.relay_url) {
            return Err(Invalid::InvalidPayload("push_target_register.relay_url"));
        }
        if self.sealing_public_key.len() != PUSH_SEALING_KEY_BYTES {
            return Err(Invalid::InvalidPayload("push_target_register.sealing_public_key"));
        }
        if let Some(qh) = &self.quiet_hours {
            qh.validate()?;
        }
        Ok(())
    }
}

impl PushTargetClear {
    /// # Errors
    /// Returns [`Invalid`] when `node_id` is empty or malformed.
    pub fn validate(&self) -> Result<(), Invalid> {
        validate_sync_id(&self.node_id, "push_target_clear.node_id")
    }
}

impl PushAlertCommand {
    /// # Errors
    /// Returns [`Invalid`] when identifiers, command kind, scope, or target timestamp are invalid.
    pub fn validate(&self) -> Result<(), Invalid> {
        validate_sync_id(&self.node_id, "push_alert_command.node_id")?;
        validate_sync_id(&self.request_id, "push_alert_command.request_id")?;
        match PushAlertCommandKind::try_from(self.kind) {
            Ok(PushAlertCommandKind::Snooze) => {
                valid_scope(self.scope_kind, &self.scope_id, "push_alert_command.scope")?;
                (self.until_unix_secs > 0)
                    .then_some(())
                    .ok_or(Invalid::InvalidPayload("push_alert_command.until_unix_secs"))
            }
            Ok(PushAlertCommandKind::Wake) => {
                valid_scope(self.scope_kind, &self.scope_id, "push_alert_command.scope")?;
                (self.until_unix_secs == 0)
                    .then_some(())
                    .ok_or(Invalid::InvalidPayload("push_alert_command.until_unix_secs"))
            }
            Ok(PushAlertCommandKind::MarkHandled) => {
                valid_scope(self.scope_kind, &self.scope_id, "push_alert_command.scope")?;
                if PushSnoozeScopeKind::try_from(self.scope_kind) != Ok(PushSnoozeScopeKind::Prompt) {
                    return Err(Invalid::InvalidPayload("push_alert_command.scope"));
                }
                (self.until_unix_secs == 0)
                    .then_some(())
                    .ok_or(Invalid::InvalidPayload("push_alert_command.until_unix_secs"))
            }
            Ok(PushAlertCommandKind::Unspecified) | Err(_) => Err(Invalid::InvalidPayload("push_alert_command.kind")),
        }
    }
}

impl PushAlertState {
    /// # Errors
    /// Returns [`Invalid`] when identifiers, list sizes, entries, or quiet hours exceed bounds.
    pub fn validate(&self) -> Result<(), Invalid> {
        validate_sync_id(&self.node_id, "push_alert_state.node_id")?;
        if self.unhandled.len() > MAX_PUSH_STATE_ITEMS
            || self.snoozes.len() > MAX_PUSH_STATE_ITEMS
            || self.handled_open_prompt_ids.len() > MAX_PUSH_STATE_ITEMS
        {
            return Err(Invalid::InvalidPayload("push_alert_state.len"));
        }
        for PushAlertUnhandledEntry {
            prompt_id, panel_id, ..
        } in &self.unhandled
        {
            validate_sync_id(prompt_id, "push_alert_state.unhandled.prompt_id")?;
            validate_sync_id(panel_id, "push_alert_state.unhandled.panel_id")?;
        }
        for PushAlertSnoozeEntry {
            scope_kind,
            scope_id,
            until_unix_secs,
        } in &self.snoozes
        {
            valid_scope(*scope_kind, scope_id, "push_alert_state.snoozes.scope")?;
            if *until_unix_secs == 0 {
                return Err(Invalid::InvalidPayload("push_alert_state.snoozes.until_unix_secs"));
            }
        }
        for id in &self.handled_open_prompt_ids {
            if id.is_empty() || id.len() > MAX_ID_BYTES {
                return Err(Invalid::InvalidPayload("push_alert_state.handled_open_prompt_ids"));
            }
            validate_sync_id(id, "push_alert_state.handled_open_prompt_ids")?;
        }
        if let Some(qh) = &self.quiet_hours {
            qh.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EnvelopePayload, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope};

    fn round_trip(payload: EnvelopePayload) -> EnvelopePayload {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
        decode_and_sanitize_envelope(&bytes)
            .expect("decode")
            .payload
            .expect("payload")
    }

    #[test]
    fn push_target_register_and_clear_round_trip_and_reject_bad_inputs() {
        let reg = PushTargetRegister {
            node_id: "home-1".into(),
            relay_url: "https://relay.example/v1".into(),
            relay_device_id: "dev-1".into(),
            sealing_public_key: vec![7; PUSH_SEALING_KEY_BYTES],
            home_id: "h-1".into(),
            quiet_hours: Some(QuietHours {
                enabled: true,
                start_minute: 22 * 60,
                end_minute: 7 * 60,
                timezone: "Europe/Oslo".into(),
            }),
        };
        assert_eq!(
            round_trip(EnvelopePayload::PushTargetRegister(reg.clone())),
            EnvelopePayload::PushTargetRegister(reg.clone())
        );

        let clear = PushTargetClear {
            node_id: "home-1".into(),
        };
        assert_eq!(
            round_trip(EnvelopePayload::PushTargetClear(clear.clone())),
            EnvelopePayload::PushTargetClear(clear)
        );

        let mut bad_url = reg.clone();
        bad_url.relay_url = "http://relay.example".into();
        assert!(bad_url.validate().is_err());

        let mut bad_key = reg.clone();
        bad_key.sealing_public_key = vec![1; 31];
        assert!(bad_key.validate().is_err());

        let mut bad_qh = reg;
        bad_qh.quiet_hours = Some(QuietHours {
            enabled: true,
            start_minute: 600,
            end_minute: 600,
            timezone: "Europe/Oslo".into(),
        });
        assert!(bad_qh.validate().is_err());
    }

    #[test]
    fn push_alert_command_and_state_round_trip_and_enforce_bounds() {
        let cmd = PushAlertCommand {
            node_id: "home-1".into(),
            request_id: "req-1".into(),
            kind: PushAlertCommandKind::Snooze as i32,
            scope_kind: PushSnoozeScopeKind::Home as i32,
            scope_id: String::new(),
            until_unix_secs: 1_800_000_000,
        };
        assert_eq!(
            round_trip(EnvelopePayload::PushAlertCommand(cmd.clone())),
            EnvelopePayload::PushAlertCommand(cmd.clone())
        );

        let mut bad_home_scope = cmd.clone();
        bad_home_scope.scope_id = "extra".into();
        assert!(bad_home_scope.validate().is_err());

        let mut bad_mark = cmd;
        bad_mark.kind = PushAlertCommandKind::MarkHandled as i32;
        bad_mark.scope_kind = PushSnoozeScopeKind::Panel as i32;
        bad_mark.scope_id = "p-1".into();
        bad_mark.until_unix_secs = 0;
        assert!(bad_mark.validate().is_err());

        let state = PushAlertState {
            node_id: "home-1".into(),
            unhandled: vec![PushAlertUnhandledEntry {
                prompt_id: "pr-1".into(),
                panel_id: "pa-1".into(),
                alert_generation: 2,
            }],
            snoozes: vec![PushAlertSnoozeEntry {
                scope_kind: PushSnoozeScopeKind::Panel as i32,
                scope_id: "pa-1".into(),
                until_unix_secs: 1_800_000_900,
            }],
            handled_open_prompt_ids: vec!["pr-handled".into()],
            quiet_hours: None,
            target_configured: true,
        };
        assert_eq!(
            round_trip(EnvelopePayload::PushAlertState(state.clone())),
            EnvelopePayload::PushAlertState(state.clone())
        );

        let mut oversized = state;
        oversized.handled_open_prompt_ids = (0..=MAX_PUSH_STATE_ITEMS).map(|i| format!("id-{i}")).collect();
        assert!(oversized.validate().is_err());
    }
}
