use std::collections::HashSet;

use crate::sanitize::ensure;
use crate::{
    DesktopReach, DesktopTarget, OpenDesktopAction, ProtocolValidationError as Invalid, clamp_machine_timestamp_ms,
    is_direct_desktop_id,
};

/// The most computers that one home can offer for managed desktops.
pub const MAX_DESKTOP_TARGETS: usize = 64;
pub const MAX_DESKTOP_TARGET_ID_BYTES: usize = 48;

/// The public local name of an allowed computer: `[a-z0-9][a-z0-9_-]{0,47}`.
#[must_use]
pub fn is_desktop_target_id(value: &str) -> bool {
    value.len() <= MAX_DESKTOP_TARGET_ID_BYTES
        && value.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

pub(crate) fn sanitize_desktop_targets(targets: &mut [DesktopTarget], now_ms: u64) -> Result<(), Invalid> {
    ensure(
        targets.len() <= MAX_DESKTOP_TARGETS,
        Invalid::CountExceeded("desktops", targets.len(), MAX_DESKTOP_TARGETS),
    )?;
    let mut seen = HashSet::with_capacity(targets.len());
    for target in targets {
        ensure(
            is_desktop_target_id(&target.target_id),
            Invalid::InvalidId("desktops.target_id"),
        )?;
        ensure(
            seen.insert(target.target_id.clone()),
            Invalid::IdentityConflict("desktops"),
        )?;
        ensure(
            target.panel_id.is_empty() || is_direct_desktop_id(&target.panel_id),
            Invalid::InvalidId("desktops.panel_id"),
        )?;
        target.reach = DesktopReach::try_from(target.reach).map_or(0, |v| v as i32);
        target.last_seen_ms = clamp_machine_timestamp_ms(target.last_seen_ms, now_ms);
    }
    Ok(())
}

pub(crate) fn validate_open_desktop(action: OpenDesktopAction) -> Result<OpenDesktopAction, Invalid> {
    ensure(
        is_desktop_target_id(&action.target_id),
        Invalid::InvalidId("board_action.open_desktop.target_id"),
    )?;
    ensure(
        is_direct_desktop_id(&action.panel_id),
        Invalid::InvalidId("board_action.open_desktop.panel_id"),
    )?;
    Ok(action)
}
