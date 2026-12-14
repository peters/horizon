//! Only sealed values travel to a home. A reply can contain presence flags, never values.
use crate::{
    HomeSettingsAction as Action, HomeSettingsOutcome as Outcome, HomeSettingsReply, HomeSettingsRequest,
    MAX_DEVICE_H264_FPS, MIN_DEVICE_FPS, ProtocolValidationError as Invalid, validate_sync_id,
};
use std::collections::HashSet;

pub const CAPABILITY_HOME_SETTINGS_V1: &str = "home-settings-v1";
pub const HOME_TEST_CONNECTIONS_VERSION: u32 = 1;
const MAX_PAIR_BYTES: usize = 2 * MAX_HOME_SECRET_VALUE_BYTES + 128;
pub const MAX_HOME_SECRET_NAMES: usize = 64;
pub const MAX_HOME_SECRET_NAME_BYTES: usize = 64;
pub const MAX_HOME_SECRET_VALUE_BYTES: usize = 16_384;
pub const HOME_SETTINGS_KEY_BYTES: usize = 32;
// Sealed box overhead, revision, replace flag and NUL-terminated name.
const FIXED_BYTES: usize = 48 + 8 + 1 + 1;

#[must_use]
pub fn valid_home_secret_identifier(text: &str) -> bool {
    text.len() <= MAX_HOME_SECRET_NAME_BYTES
        && text.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && text
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

impl crate::HomeTestNames {
    /// Only a dedicated, matching pair. A caller cannot repurpose an
    /// unrelated secret as an account on a different service.
    #[must_use]
    pub fn is_test_pair(&self) -> bool {
        let Some(prefix) = self.username.strip_suffix("BROWSERSTACK_USERNAME") else {
            return false;
        };
        valid_home_secret_identifier(&self.username)
            && valid_home_secret_identifier(&self.access_key)
            && (prefix.is_empty() || prefix.ends_with('_'))
            && self.access_key.strip_suffix("BROWSERSTACK_ACCESS_KEY") == Some(prefix)
    }
}

impl crate::HomeTestEdit {
    fn valid(&self) -> bool {
        use crate::home_test_edit::Source;
        (self.websites || self.apps)
            && match &self.source {
                Some(Source::Names(names)) => names.is_test_pair(),
                Some(Source::SealedPair(bytes)) => (64..=MAX_PAIR_BYTES).contains(&bytes.len()),
                Some(Source::Disconnect(true)) => true,
                _ => false,
            }
    }
}

impl HomeSettingsRequest {
    /// # Errors
    /// Returns a fixed error for malformed actions. The home checks reserved names and the sealed content.
    pub fn validate(&self) -> Result<(), Invalid> {
        validate_sync_id(&self.node_id, "home_settings.node_id")?;
        let valid = match self.action.as_ref() {
            Some(Action::Inspect(true)) => self.revision == 0,
            Some(Action::Agents(_)) => self.revision != 0,
            Some(Action::Streaming(v)) => {
                self.revision != 0 && (MIN_DEVICE_FPS..=MAX_DEVICE_H264_FPS).contains(&v.max_fps)
            }
            Some(Action::Store(s)) => {
                let base = FIXED_BYTES + s.name.len();
                self.revision != 0
                    && valid_home_secret_identifier(&s.name)
                    && (base + 1..=base + MAX_HOME_SECRET_VALUE_BYTES).contains(&s.sealed_value.len())
            }
            Some(Action::Remove(n)) => self.revision != 0 && valid_home_secret_identifier(n),
            Some(Action::Tests(edit)) => self.revision != 0 && edit.valid(),
            _ => false,
        };
        (self.request_id > 0 && valid)
            .then_some(())
            .ok_or(Invalid::InvalidPayload("home_settings.request"))
    }
}

impl HomeSettingsReply {
    pub(crate) fn validate(&self) -> Result<(), Invalid> {
        let invalid = Invalid::InvalidPayload("home_settings.reply");
        if self.request_id == 0 || self.outcome() == Outcome::Unspecified {
            return Err(invalid);
        }
        if self.outcome() != Outcome::Ok {
            return self.snapshot.is_none().then_some(()).ok_or(invalid);
        }
        let Some(s) = self.snapshot.as_ref() else {
            return Err(invalid);
        };
        let mut names = HashSet::new();
        if s.revision == 0
            || s.public_key.len() != HOME_SETTINGS_KEY_BYTES
            || s.tests.is_some_and(|tests| tests.version == 0)
            || s.agents.is_none()
            || !s
                .streaming
                .is_some_and(|v| (MIN_DEVICE_FPS..=MAX_DEVICE_H264_FPS).contains(&v.max_fps))
            || s.secrets.len() > MAX_HOME_SECRET_NAMES
            || !s
                .secrets
                .iter()
                .all(|entry| valid_home_secret_identifier(&entry.name) && names.insert(&entry.name))
        {
            return Err(invalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HomeAgentOptions, HomeSecretStatus, HomeSecretWrite, HomeSettingsSnapshot, HomeStreamingOptions};

    #[test]
    fn sync_home_settings_rejects_bad_actions_and_invalid_snapshots() {
        let mut request = HomeSettingsRequest {
            request_id: 1,
            node_id: "home".into(),
            revision: 1,
            action: Some(Action::Store(HomeSecretWrite {
                name: "A".into(),
                replace: false,
                sealed_value: vec![0; FIXED_BYTES + 2],
            })),
        };
        assert!(request.validate().is_ok());
        request.revision = 0;
        assert!(request.validate().is_err());
        request.action = Some(Action::Inspect(true));
        assert!(request.validate().is_ok());
        request.revision = 2;
        for action in [
            Action::Remove("bad".into()),
            Action::Inspect(false),
            Action::Streaming(HomeStreamingOptions::default()),
            Action::Store(HomeSecretWrite {
                name: "A".into(),
                replace: true,
                sealed_value: vec![0; MAX_HOME_SECRET_VALUE_BYTES + 100],
            }),
        ] {
            request.action = Some(action);
            assert!(request.validate().is_err());
        }
        let snapshot = HomeSettingsSnapshot {
            agents: Some(HomeAgentOptions::default()),
            streaming: Some(HomeStreamingOptions {
                max_fps: 30,
                jpeg_only: false,
            }),
            public_key: vec![1; 32],
            revision: 1,
            secrets: vec![HomeSecretStatus {
                name: "KEY".into(),
                present: true,
            }],
            linux: true,
            tests: None,
        };
        let mut reply = HomeSettingsReply {
            request_id: 1,
            outcome: Outcome::Ok as i32,
            snapshot: Some(snapshot.clone()),
        };
        assert!(reply.validate().is_ok());
        reply.outcome = Outcome::Busy as i32;
        assert!(reply.validate().is_err());
        reply.outcome = Outcome::Ok as i32;
        reply
            .snapshot
            .as_mut()
            .expect("snapshot")
            .secrets
            .extend(snapshot.secrets);
        assert!(reply.validate().is_err());
    }
}
