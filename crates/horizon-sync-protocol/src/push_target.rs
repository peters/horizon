//! Wire validation bounds for the `push-target-v1` capability messages.

use crate::{
    MAX_ID_BYTES, ProtocolValidationError as Invalid, PushAlertCommand, PushAlertCommandKind, PushAlertPullRequest,
    PushAlertSnoozeEntry, PushAlertState, PushAlertUnhandledEntry, PushSnoozeScopeKind, PushTargetClear,
    PushTargetRegister, QuietHours, validate_repo_name_with_owner, validate_sync_id,
};

pub const CAPABILITY_PUSH_TARGET_V1: &str = "push-target-v1";
pub const MAX_PUSH_RELAY_URL_BYTES: usize = 256;
pub const PUSH_SEALING_KEY_BYTES: usize = 32;
pub const HOME_KEY_ID_B64U_LEN: usize = 22;
pub const HOME_SIGNING_PUBLIC_KEY_B64U_LEN: usize = 43;
pub const MAX_QUIET_HOURS_TIMEZONE_BYTES: usize = 64;
pub const MINUTES_PER_DAY: u32 = 24 * 60;
pub const MAX_PUSH_STATE_ITEMS: usize = 256;
/// Maximum number of pull requests watched at the same time on one home.
pub const MAX_WATCHED_PULL_REQUESTS: usize = 20;
/// Maximum allowed snooze horizon (30 days in seconds).
pub const MAX_PUSH_SNOOZE_SECS: u64 = 30 * 24 * 3600;

fn b64u_index(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn valid_canonical_b64u_exact(raw: &str, expected_len: usize, trailing_zero_mask: u8) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != expected_len {
        return false;
    }
    let Some(&last) = bytes.last() else {
        return false;
    };
    let Some(last_idx) = b64u_index(last) else {
        return false;
    };
    (last_idx & trailing_zero_mask) == 0 && bytes.iter().all(|&b| b64u_index(b).is_some())
}

fn validate_b64u_token(raw: &str, field: &'static str) -> Result<(), Invalid> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_ID_BYTES || !bytes.iter().all(|&b| b64u_index(b).is_some()) {
        return Err(Invalid::InvalidId(field));
    }
    Ok(())
}

fn valid_timezone_token(tz: &str) -> bool {
    !tz.is_empty()
        && tz.len() <= MAX_QUIET_HOURS_TIMEZONE_BYTES
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
}

fn valid_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url.len() > MAX_PUSH_RELAY_URL_BYTES || rest.is_empty() {
        return false;
    }
    if !url
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'\'' | b'?' | b'#'))
    {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    !authority.is_empty() && !authority.contains('@')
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
    /// Returns [`Invalid::InvalidPayload`] if enabled quiet hours have invalid minutes or timezone syntax,
    /// or if disabled quiet hours carry malformed non-empty timezone syntax.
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
        validate_b64u_token(&self.relay_device_id, "push_target_register.relay_device_id")?;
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
    /// Returns [`Invalid`] when identifiers, command kind, scope, pull request, or target timestamp are invalid.
    pub fn validate(&self) -> Result<(), Invalid> {
        validate_sync_id(&self.node_id, "push_alert_command.node_id")?;
        validate_sync_id(&self.request_id, "push_alert_command.request_id")?;
        match PushAlertCommandKind::try_from(self.kind) {
            Ok(PushAlertCommandKind::WatchPullRequest | PushAlertCommandKind::UnwatchPullRequest) => {
                validate_repo_name_with_owner(&self.repository, "push_alert_command.repository")?;
                if self.number == 0 {
                    return Err(Invalid::InvalidPayload("push_alert_command.number"));
                }
                if PushSnoozeScopeKind::try_from(self.scope_kind) != Ok(PushSnoozeScopeKind::Unspecified)
                    || !self.scope_id.is_empty()
                {
                    return Err(Invalid::InvalidPayload("push_alert_command.scope"));
                }
                (self.until_unix_secs == 0)
                    .then_some(())
                    .ok_or(Invalid::InvalidPayload("push_alert_command.until_unix_secs"))
            }
            Ok(PushAlertCommandKind::Snooze) => {
                self.require_no_pull_request()?;
                valid_scope(self.scope_kind, &self.scope_id, "push_alert_command.scope")?;
                (self.until_unix_secs > 0)
                    .then_some(())
                    .ok_or(Invalid::InvalidPayload("push_alert_command.until_unix_secs"))
            }
            Ok(PushAlertCommandKind::Wake) => {
                self.require_no_pull_request()?;
                valid_scope(self.scope_kind, &self.scope_id, "push_alert_command.scope")?;
                (self.until_unix_secs == 0)
                    .then_some(())
                    .ok_or(Invalid::InvalidPayload("push_alert_command.until_unix_secs"))
            }
            Ok(PushAlertCommandKind::MarkHandled) => {
                self.require_no_pull_request()?;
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

    fn require_no_pull_request(&self) -> Result<(), Invalid> {
        if !self.repository.is_empty() || self.number != 0 {
            return Err(Invalid::InvalidPayload("push_alert_command.repository"));
        }
        Ok(())
    }
}

impl PushAlertState {
    /// # Errors
    /// Returns [`Invalid`] when identifiers, list sizes, entries, signing identity, or quiet hours exceed bounds.
    pub fn validate(&self) -> Result<(), Invalid> {
        validate_sync_id(&self.node_id, "push_alert_state.node_id")?;
        if self.unhandled.len() > MAX_PUSH_STATE_ITEMS
            || self.snoozes.len() > MAX_PUSH_STATE_ITEMS
            || self.handled_open_prompt_ids.len() > MAX_PUSH_STATE_ITEMS
            || self.acked_request_ids.len() > MAX_PUSH_STATE_ITEMS
            || self.watched_pull_requests.len() > MAX_WATCHED_PULL_REQUESTS
        {
            return Err(Invalid::InvalidPayload("push_alert_state.len"));
        }
        if !self.target_device_id.is_empty() {
            validate_sync_id(&self.target_device_id, "push_alert_state.target_device_id")?;
        }
        if self.home_key_id.is_empty() != self.home_signing_public_key.is_empty() {
            return Err(Invalid::InvalidPayload("push_alert_state.home_signing_key"));
        }
        if !self.home_key_id.is_empty() {
            if !valid_canonical_b64u_exact(&self.home_key_id, HOME_KEY_ID_B64U_LEN, 0x0f) {
                return Err(Invalid::InvalidPayload("push_alert_state.home_key_id"));
            }
            if !valid_canonical_b64u_exact(&self.home_signing_public_key, HOME_SIGNING_PUBLIC_KEY_B64U_LEN, 0x03) {
                return Err(Invalid::InvalidPayload("push_alert_state.home_signing_public_key"));
            }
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
        for id in &self.acked_request_ids {
            validate_sync_id(id, "push_alert_state.acked_request_ids")?;
        }
        for PushAlertPullRequest { repository, number } in &self.watched_pull_requests {
            validate_repo_name_with_owner(repository, "push_alert_state.watched_pull_requests.repository")?;
            if *number == 0 {
                return Err(Invalid::InvalidPayload("push_alert_state.watched_pull_requests.number"));
            }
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
            relay_device_id: "-dev_1-abc".into(),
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

        for bad_url in [
            "http://relay.example",
            "https://relay.example?x=1",
            "https://relay.example#frag",
            "https://user:pass@relay.example/v1",
            "https://user@relay.example",
            "https:///no-host",
        ] {
            let mut bad = reg.clone();
            bad.relay_url = bad_url.into();
            assert!(bad.validate().is_err(), "expected invalid url: {bad_url}");
        }

        for bad_dev_id in ["", "dev.1", "dev:1", "dev 1", "dev\n1"] {
            let mut bad = reg.clone();
            bad.relay_device_id = bad_dev_id.into();
            assert!(bad.validate().is_err(), "expected invalid device id: {bad_dev_id:?}");
        }

        let mut bad_key = reg.clone();
        bad_key.sealing_public_key = vec![1; 31];
        assert!(bad_key.validate().is_err());

        let mut bad_qh = reg.clone();
        bad_qh.quiet_hours = Some(QuietHours {
            enabled: true,
            start_minute: 600,
            end_minute: 600,
            timezone: "Europe/Oslo".into(),
        });
        assert!(bad_qh.validate().is_err());

        // Disabled quiet hours allow empty or syntactically valid timezone, and reject bad syntax.
        let mut disabled_empty = reg.clone();
        disabled_empty.quiet_hours = Some(QuietHours {
            enabled: false,
            start_minute: 0,
            end_minute: 0,
            timezone: String::new(),
        });
        assert!(disabled_empty.validate().is_ok());

        let mut disabled_valid_tz = reg.clone();
        disabled_valid_tz.quiet_hours = Some(QuietHours {
            enabled: false,
            start_minute: 0,
            end_minute: 0,
            timezone: "Europe/Oslo".into(),
        });
        assert!(disabled_valid_tz.validate().is_ok());

        let mut disabled_bad_tz = reg;
        disabled_bad_tz.quiet_hours = Some(QuietHours {
            enabled: false,
            start_minute: 0,
            end_minute: 0,
            timezone: "bad tz\n".into(),
        });
        assert!(disabled_bad_tz.validate().is_err());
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
            repository: String::new(),
            number: 0,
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

        // Canonical b64u for 16 bytes (all 0x04 -> 22 chars ending in 'A'/'Q'/'g'/'w')
        // and 32 bytes (RFC 7748 public key -> 43 chars ending in index with bottom 2 bits == 0).
        let valid_key_id = "BAQEBBAQEBBAQEBBAQEBAQ";
        let valid_pub_key = "hSDwCYkwp1R0i33ctD73Wg2_Og0mOBr066SpjqqbTmo";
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
            home_key_id: valid_key_id.into(),
            home_signing_public_key: valid_pub_key.into(),
            acked_request_ids: vec!["req-1".into(), "req-2".into()],
            watched_pull_requests: Vec::new(),
            watches_pull_requests: false,
            target_device_id: String::new(),
        };
        assert_eq!(
            round_trip(EnvelopePayload::PushAlertState(state.clone())),
            EnvelopePayload::PushAlertState(state.clone())
        );

        // Paired presence: both empty is valid; only one present is rejected.
        let mut both_empty = state.clone();
        both_empty.home_key_id.clear();
        both_empty.home_signing_public_key.clear();
        assert!(both_empty.validate().is_ok());

        let mut only_key_id = state.clone();
        only_key_id.home_signing_public_key.clear();
        assert!(only_key_id.validate().is_err());

        let mut only_pub_key = state.clone();
        only_pub_key.home_key_id.clear();
        assert!(only_pub_key.validate().is_err());

        // Non-canonical trailing bits must be rejected (last char 'B' has index 1: 1 & 0x0f != 0; 1 & 0x03 != 0).
        let mut non_canon_id = state.clone();
        non_canon_id.home_key_id = "BAQEBBAQEBBAQEBBAQEBAB".into();
        assert!(non_canon_id.validate().is_err());

        let mut non_canon_pub = state.clone();
        non_canon_pub.home_signing_public_key = "hSDwCYkwp1R0i33ctD73Wg2_Og0mOBr066SpjqqbTmp".into();
        assert!(non_canon_pub.validate().is_err());

        let mut bad_ack_id = state.clone();
        bad_ack_id.acked_request_ids = vec!["-bad-leading-dash".into()];
        assert!(bad_ack_id.validate().is_err());

        let mut oversized_acked = state.clone();
        oversized_acked.acked_request_ids = (0..=MAX_PUSH_STATE_ITEMS).map(|i| format!("ack-{i}")).collect();
        assert!(oversized_acked.validate().is_err());

        let mut oversized = state;
        oversized.handled_open_prompt_ids = (0..=MAX_PUSH_STATE_ITEMS).map(|i| format!("id-{i}")).collect();
        assert!(oversized.validate().is_err());
    }

    #[test]
    fn push_alert_watch_pull_request_wire_round_trips_and_validates() {
        for kind in [
            PushAlertCommandKind::WatchPullRequest,
            PushAlertCommandKind::UnwatchPullRequest,
        ] {
            let cmd = PushAlertCommand {
                node_id: "home-1".into(),
                request_id: "req-w1".into(),
                kind: kind as i32,
                repository: "example/app".into(),
                number: 42,
                ..Default::default()
            };
            assert_eq!(
                round_trip(EnvelopePayload::PushAlertCommand(cmd.clone())),
                EnvelopePayload::PushAlertCommand(cmd.clone())
            );
            for bad_repo in ["", "example", "../bad", "a/b/c"] {
                let mut bad = cmd.clone();
                bad.repository = bad_repo.into();
                assert!(bad.validate().is_err(), "expected invalid repo: {bad_repo:?}");
            }
            let invalid = |mutate: fn(&mut PushAlertCommand)| {
                let mut bad = cmd.clone();
                mutate(&mut bad);
                assert!(bad.validate().is_err());
            };
            invalid(|c| c.number = 0);
            invalid(|c| c.scope_kind = PushSnoozeScopeKind::Home as i32);
            invalid(|c| c.scope_id = "p-1".into());
            invalid(|c| c.until_unix_secs = 1_800_000_000);
        }

        for (kind, scope_kind, scope_id, until) in [
            (PushAlertCommandKind::Snooze, PushSnoozeScopeKind::Home, "", 1_800_000),
            (PushAlertCommandKind::Wake, PushSnoozeScopeKind::Home, "", 0),
            (PushAlertCommandKind::MarkHandled, PushSnoozeScopeKind::Prompt, "p-1", 0),
        ] {
            let base = PushAlertCommand {
                node_id: "home-1".into(),
                request_id: "req-old".into(),
                kind: kind as i32,
                scope_kind: scope_kind as i32,
                scope_id: scope_id.into(),
                until_unix_secs: until,
                ..Default::default()
            };
            let mut with_repo = base.clone();
            with_repo.repository = "example/app".into();
            assert!(with_repo.validate().is_err());
            let mut with_num = base;
            with_num.number = 7;
            assert!(with_num.validate().is_err());
        }

        // Old bytes without fields 10 to 12 decode to an empty list, `false` and no owner.
        let old = PushAlertState {
            node_id: "home-1".into(),
            target_configured: true,
            ..Default::default()
        };
        let EnvelopePayload::PushAlertState(decoded_old) = round_trip(EnvelopePayload::PushAlertState(old)) else {
            panic!("expected PushAlertState");
        };
        assert!(decoded_old.watched_pull_requests.is_empty() && !decoded_old.watches_pull_requests);
        assert!(decoded_old.target_device_id.is_empty());

        let pr = |number| PushAlertPullRequest {
            repository: "example/app".into(),
            number,
        };
        let mut state = PushAlertState {
            node_id: "home-1".into(),
            watches_pull_requests: true,
            watched_pull_requests: (1..=u64::try_from(MAX_WATCHED_PULL_REQUESTS).expect("20"))
                .map(pr)
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            round_trip(EnvelopePayload::PushAlertState(state.clone())),
            EnvelopePayload::PushAlertState(state.clone())
        );
        state.watched_pull_requests.push(pr(21));
        assert!(state.validate().is_err());
        state.watched_pull_requests = vec![pr(0)];
        assert!(state.validate().is_err());

        state.watched_pull_requests.clear();
        state.target_device_id = "away-1".into();
        assert_eq!(
            round_trip(EnvelopePayload::PushAlertState(state.clone())),
            EnvelopePayload::PushAlertState(state.clone())
        );
        state.target_device_id = "away 1".into();
        assert!(state.validate().is_err());
    }
}
