//! Keep the key, active device and its bearer generation together.

use horizon_sync_protocol::{DeviceRole, InputOutcome};
use rusqlite::{OptionalExtension as _, Transaction, params};

use super::{APPROVE, CHECK, REFUSED, Replacement, TRUST, credential_handle, exact_hex, setup_key, verify};
use crate::auth::sha256_digest;
use crate::self_revoke::is_self_revoke_allowed;
use crate::store::{bump_board_rev, sql_i64};
use crate::{DeviceInfo, HubStore, Result};

pub(crate) struct Receipt {
    pub info: DeviceInfo,
    pub header: String,
    pub retired_id: Option<String>,
}

pub(crate) fn authorize(store: &mut HubStore, token: &str, text: &str, now_ms: u64) -> Result<Receipt> {
    // Limit parsing work before allocating strings or verifying signatures under the hub lock.
    if text.len() > 1024 || !text.is_ascii() {
        return Err(REFUSED);
    }
    let handle = credential_handle(token);
    let now_secs = now_ms / 1000;
    let (info, key, retired_id) = match text.split(':').next() {
        Some(APPROVE) => {
            exact_hex(token, 64)?;
            let digest = sha256_digest(token);
            let proof = Replacement::parse(text, &digest)?;
            let tx = store.imm_tx()?;
            let old = active_pin(&tx, proof.old_handle)?;
            verify(&old.key, proof.signed, now_secs)?;
            let info = replace(&tx, &old, &digest, &handle, now_ms)?;
            tx.commit()?;
            (info, old.key, Some(old.id))
        }
        Some(TRUST | CHECK) => {
            let info = store.authenticate_bearer(token)?;
            if !is_self_revoke_allowed(&info.device_id, !info.node_id.is_empty(), None) {
                return Err(REFUSED);
            }
            let key = if text == CHECK {
                None
            } else {
                Some(setup_key(text, now_secs)?)
            };
            let tx = store.imm_tx()?;
            if let Some(key) = key {
                // A second enrollment can never change the key of a live pairing.
                tx.execute(
                    "INSERT INTO recovery_pins (device_id, handle, public_key)
                     SELECT device_id, ?1, ?2 FROM devices
                     WHERE device_id = ?3 AND revoked_at_ms IS NULL AND token_sha256 = ?4 AND node_id = ''
                     ON CONFLICT(device_id) DO NOTHING",
                    params![handle, key, info.device_id, sha256_digest(token)],
                )?;
            }
            let pin = active_pin(&tx, &handle)?;
            if pin.id != info.device_id || pin.role != info.role || key.is_some_and(|k| k != pin.key) {
                return Err(REFUSED);
            }
            tx.commit()?;
            (info, pin.key, None)
        }
        _ => return Err(REFUSED),
    };
    Ok(Receipt {
        info,
        header: format!("horizon-trusted-v1:{handle}:{}", hex::encode(key)),
        retired_id,
    })
}

struct ActivePin {
    id: String,
    name: String,
    role: DeviceRole,
    key: [u8; 32],
}

fn active_pin(tx: &Transaction<'_>, handle: &str) -> Result<ActivePin> {
    let pin = tx
        .query_row(
            "SELECT d.device_id, d.display_name, d.role, r.public_key
             FROM recovery_pins r JOIN devices d USING(device_id)
             WHERE r.handle = ?1 AND d.revoked_at_ms IS NULL AND d.node_id = ''",
            [handle],
            |row| {
                Ok(ActivePin {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    role: DeviceRole::try_from(row.get::<_, i32>(2)?).unwrap_or(DeviceRole::Unspecified),
                    key: row.get(3)?,
                })
            },
        )
        .optional()?
        .ok_or(REFUSED)?;
    if pin.role == DeviceRole::Unspecified || !is_self_revoke_allowed(&pin.id, false, None) {
        return Err(REFUSED);
    }
    Ok(pin)
}

fn replace(tx: &Transaction<'_>, old: &ActivePin, digest: &[u8; 32], handle: &str, now_ms: u64) -> Result<DeviceInfo> {
    let id = format!("recovered-{handle}");
    let now = sql_i64(now_ms)?;
    // The trigger removes the old pin. Both writes roll back if the new identity is already held.
    if tx.execute(
        "UPDATE devices SET revoked_at_ms = ?1 WHERE device_id = ?2 AND revoked_at_ms IS NULL",
        params![now, old.id],
    )? != 1
        || tx.execute(
            "INSERT INTO devices (device_id, display_name, role, token_sha256, node_id, created_at_ms)
         SELECT ?1, ?2, ?3, ?4, '', ?5
         WHERE NOT EXISTS (SELECT 1 FROM devices WHERE device_id = ?1 OR token_sha256 = ?4)",
            params![id, old.name, old.role as i32, digest, now],
        )? != 1
    {
        return Err(REFUSED);
    }
    tx.execute(
        "INSERT INTO recovery_pins (device_id, handle, public_key) VALUES (?1, ?2, ?3)",
        params![id, handle, old.key],
    )?;
    tx.execute(
        "UPDATE input_queue SET outcome = ?1, detail = 'device_replaced' WHERE device_id = ?2 AND outcome = 0",
        params![InputOutcome::Refused as i32, old.id],
    )?;
    bump_board_rev(tx)?;
    Ok(DeviceInfo {
        device_id: id,
        display_name: old.name.clone(),
        role: old.role,
        node_id: String::new(),
        created_at_ms: now_ms,
        revoked_at_ms: None,
        last_seen_ms: 0,
    })
}
