//! `horizon home join`: pair this computer as an away device without a window (`SYNC-47`).
//!
//! It uses the same pairing steps as **Pair & Connect** in the Device Sync window
//! (`horizon_core::sync::away_pair`), and then writes the settings and the token
//! that the window writes. The name of a home on a slow link comes after that.

use std::fmt;
use std::path::Path;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    AwayPairEndpoint, AwayPairProgress, AwayPairRequest, AwayPairTarget, DEFAULT_HUB_PORT, ParsedPairingInput,
    SyncBoardSummary, SyncDeviceRole, SyncMode, SyncSubscriber, apply_away_pair, away_pair_progress,
    friendly_away_error, late_home_name, parse_pairing_input, start_away_pair,
};
use horizon_core::{Config, HorizonHome, SessionStore, current_unix_millis};
use zeroize::Zeroizing;

use super::format::role_label;
use super::ipc::{ControlIpcError, ControlRequest, send_control_request};
use super::{next_non_flag_value, service};
use crate::app::AWAY_SUBSCRIBER_TIMING;

const JOIN_TIMEOUT: Duration = Duration::from_secs(30);
const JOIN_POLL: Duration = Duration::from_millis(50);
/// How long the command stays connected after the pairing for the name of a home
/// that did not answer the name probe.
const LATE_NAME_TIMEOUT: Duration = Duration::from_secs(5);
const SUBSCRIBER_SHUTDOWN: Duration = Duration::from_secs(2);

/// A pairing link or code from the command line. Its `Debug` output hides the value.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PairingSecret(Zeroizing<String>);

impl PairingSecret {
    pub(crate) fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
}

impl fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingSecret([REDACTED])")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JoinInput {
    Link(PairingSecret),
    Address { home: String, code: PairingSecret },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JoinArgs {
    pub input: JoinInput,
    pub device_name: Option<String>,
    pub replace: bool,
}

/// Arguments of `horizon home join` while the parser reads them.
#[derive(Default)]
pub(super) struct JoinParse {
    pub link: Option<PairingSecret>,
    home: Option<String>,
    code: Option<PairingSecret>,
    name: Option<String>,
    replace: bool,
}

impl JoinParse {
    pub(super) fn flag<I: Iterator<Item = String>>(&mut self, flag: &str, args: &mut I) -> Result<(), String> {
        match flag {
            "--home" => self.home = Some(next_non_flag_value(args, flag)?),
            "--code" => self.code = Some(PairingSecret::new(next_non_flag_value(args, flag)?)),
            "--name" => self.name = Some(next_non_flag_value(args, flag)?),
            _ => self.replace = true,
        }
        Ok(())
    }

    pub(super) fn finish(self) -> Result<JoinArgs, String> {
        let input = match (self.link, self.home, self.code) {
            (Some(link), None, None) => JoinInput::Link(link),
            (None, Some(home), Some(code)) => JoinInput::Address { home, code },
            (Some(_), _, _) => return Err("give a pairing link or --home with --code, not both".into()),
            _ => {
                return Err(
                    "horizon home join requires a horizon://pair link, or --home <host[:port]> with --code <code>"
                        .into(),
                );
            }
        };
        Ok(JoinArgs {
            input,
            device_name: self.name,
            replace: self.replace,
        })
    }
}

pub(crate) fn execute_join(horizon_home: &HorizonHome, config_path: &Path, args: &JoinArgs) -> Result<(), String> {
    let abs_config_path = service::absolutize_path(config_path, "config path")?;
    refuse_running_home(horizon_home)?;
    let config = crate::load_config(&abs_config_path)?;
    refuse_live_window(horizon_home, &abs_config_path)?;
    if config.sync.mode == SyncMode::Home {
        return Err(
            "this computer is a Device Sync home. Stop being home in Device Sync first, \
                    then pair it as an away device."
                .into(),
        );
    }

    let req = build_request(&config, args)?;
    let root = horizon_home.root();
    refuse_existing_pair(root, &config, &req, args.replace)?;
    check_home_fits(&config, &req)?;

    let (sub, endpoint, start_err) = start_away_pair(root, &config, &req, AWAY_SUBSCRIBER_TIMING);
    let home_name = endpoint.resolved_name.clone();
    let mut sub = match (sub, start_err) {
        (Some(sub), None) => sub,
        (sub, err) => {
            stop_subscriber(sub);
            let raw = err.unwrap_or_else(|| "cannot start the connection to the home".into());
            return Err(friendly_away_error(&raw, &home_name, true));
        }
    };
    println!("Pairing with {home_name}...");
    let paired = wait_for_redeem(&sub, &home_name)
        .and_then(|redeemed| save_pairing(root, &abs_config_path, &config, &req, endpoint, redeemed));
    if let Ok(Some(home_id)) = &paired
        && let Some(board) = wait_for_home_board(&sub, &config)
    {
        save_late_name(horizon_home, &abs_config_path, home_id, &board);
    }
    let _ = sub.shutdown(SUBSCRIBER_SHUTDOWN);
    paired.map(|_| ())
}

/// Save the redeemed pairing. Returns the ID of the home when its name is still
/// the label of its address.
fn save_pairing(
    root: &Path,
    abs_config_path: &Path,
    config: &Config,
    req: &AwayPairRequest,
    endpoint: AwayPairEndpoint,
    (token, role): (Zeroizing<String>, SyncDeviceRole),
) -> Result<Option<String>, String> {
    let home_id = endpoint.home_id.clone();
    let address_name = (!endpoint.name_from_home).then(|| endpoint.resolved_name.clone());
    let mut next = config.clone();
    apply_away_pair(&mut next.sync, endpoint, req.device_name.clone(), role, now_unix_ms())
        .map_err(|err| err.to_string())?;
    Config::write_home_sync_token(root, &home_id, &token)
        .map_err(|err| format!("cannot save the home token: {err}"))?;
    if let Err(err) = Config::save(abs_config_path, &next) {
        let _ = Config::delete_home_sync_token(root, &home_id);
        return Err(format!("cannot save the settings: {err}"));
    }
    let home_name = next
        .sync
        .find_home(&home_id)
        .map_or("the home", |home| home.name.as_str());
    println!(
        "Paired {} with {home_name} ({}). Start Horizon to see the home board.",
        req.device_name,
        role_label(role)
    );
    let needs_name = address_name.is_some_and(|name| name == home_name);
    Ok(needs_name.then_some(home_id))
}

/// Wait a short time for the first board that names a node of the home.
fn wait_for_home_board(sub: &SyncSubscriber, config: &Config) -> Option<SyncBoardSummary> {
    let (local_node_id, _, _) = config.sync.effective_identity();
    let deadline = Instant::now() + LATE_NAME_TIMEOUT;
    while Instant::now() < deadline {
        if sub.is_online()
            && let Some(board) = sub.board_summary()
            && board.nodes.iter().any(|node| node.node_id != local_node_id)
        {
            return Some(board);
        }
        std::thread::sleep(JOIN_POLL);
    }
    None
}

/// Replace the address with the name of the home in the settings on disk. The
/// pairing is complete, so a failure here only leaves the address as the name.
pub(super) fn save_late_name(
    horizon_home: &HorizonHome,
    abs_config_path: &Path,
    home_id: &str,
    board: &SyncBoardSummary,
) {
    // A person can start Horizon as soon as the pairing is saved. That window
    // takes the name from the board and would write over these settings.
    if refuse_live_window(horizon_home, abs_config_path).is_err() {
        return;
    }
    let Ok(mut config) = crate::load_config(abs_config_path) else {
        return;
    };
    let (local_node_id, _, _) = config.sync.effective_identity();
    let Some(home) = config.sync.homes.iter_mut().find(|home| home.id == home_id) else {
        return;
    };
    let Some(name) = late_home_name(home, &local_node_id, board) else {
        return;
    };
    home.name.clone_from(&name);
    match Config::save(abs_config_path, &config) {
        Ok(()) => println!("The name of the home is {name}."),
        Err(err) => eprintln!("warning: cannot save the name of the home: {err}"),
    }
}

fn build_request(config: &Config, args: &JoinArgs) -> Result<AwayPairRequest, String> {
    let (code, address) = match &args.input {
        JoinInput::Link(raw) => match parse_pairing_input(&raw.0).map_err(|err| err.to_string())? {
            ParsedPairingInput::Link(link) => (link.normalized_code(), link.ws_hub_url(DEFAULT_HUB_PORT)),
            ParsedPairingInput::Code(_) => {
                return Err("give a horizon://pair link, or --home <host[:port]> with --code <code>".into());
            }
        },
        JoinInput::Address { home, code } => match parse_pairing_input(&code.0).map_err(|err| err.to_string())? {
            ParsedPairingInput::Code(code) => (code, home.trim().to_string()),
            ParsedPairingInput::Link(_) => return Err("--code takes the pairing code, not a link".into()),
        },
    };
    let target = AwayPairTarget {
        address: &address,
        discovered: None,
    };
    let device_name = args.device_name.as_deref().unwrap_or_default();
    AwayPairRequest::new(target, code, device_name, || config.sync.effective_identity().2)
        .map_err(|err| err.to_string())
}

fn refuse_running_home(horizon_home: &HorizonHome) -> Result<(), String> {
    match send_control_request(horizon_home, &ControlRequest::Status) {
        Err(ControlIpcError::NotRunning) => Ok(()),
        Err(ControlIpcError::UnsafePath(reason)) => Err(format!("unsafe control socket path: {reason}")),
        Ok(_) | Err(_) => Err(
            "a Horizon home runs for this HORIZON_HOME. Stop it with 'horizon home stop', \
                         then pair this computer as an away device."
                .into(),
        ),
    }
}

fn refuse_live_window(horizon_home: &HorizonHome, abs_config_path: &Path) -> Result<(), String> {
    let store = SessionStore::new(horizon_home.clone(), abs_config_path.to_path_buf());
    let has_live_session = store
        .list_profile_sessions()
        .is_ok_and(|sessions| sessions.iter().any(|session| session.is_live));
    if has_live_session {
        return Err(
            "a Horizon window uses these settings and would replace the pairing when it saves. \
                    Close Horizon, then run 'horizon home join' again."
                .into(),
        );
    }
    Ok(())
}

fn refuse_existing_pair(root: &Path, config: &Config, req: &AwayPairRequest, replace: bool) -> Result<(), String> {
    let Some(saved) = config.sync.find_home_by_address(&req.ws_url) else {
        return Ok(());
    };
    let has_token = Config::read_home_sync_token(root, &saved.id)
        .map_err(|err| err.to_string())?
        .is_some();
    if has_token && !replace {
        return Err(format!(
            "this computer is already paired with {}. Add --replace to pair it again with this code; \
             the home then replaces the token of this computer.",
            saved.name
        ));
    }
    Ok(())
}

/// Make sure that the home can be saved before the code is used, because a
/// redeemed code cannot be used again.
fn check_home_fits(config: &Config, req: &AwayPairRequest) -> Result<(), String> {
    let mut probe = config.sync.clone();
    let endpoint = AwayPairEndpoint {
        home_id: req.home_id.clone(),
        ws_url: req.ws_url.clone(),
        resolved_name: req.initial_name.clone(),
        name_from_home: req.name_from_discovery,
    };
    apply_away_pair(&mut probe, endpoint, req.device_name.clone(), SyncDeviceRole::Full, 0)
        .map_err(|err| err.to_string())
}

fn wait_for_redeem(sub: &SyncSubscriber, home_name: &str) -> Result<(Zeroizing<String>, SyncDeviceRole), String> {
    let deadline = Instant::now() + JOIN_TIMEOUT;
    loop {
        match away_pair_progress(sub) {
            AwayPairProgress::Redeemed { token, role } => return Ok((token, role)),
            AwayPairProgress::Failed(err) => return Err(friendly_away_error(&err, home_name, true)),
            AwayPairProgress::Waiting if Instant::now() >= deadline => {
                return Err(format!(
                    "{home_name} did not accept the code in {} seconds. Make sure that the home runs, \
                     that Tailscale is on, and that the code is new.",
                    JOIN_TIMEOUT.as_secs()
                ));
            }
            AwayPairProgress::Waiting => std::thread::sleep(JOIN_POLL),
        }
    }
}

fn stop_subscriber(sub: Option<SyncSubscriber>) {
    if let Some(mut sub) = sub {
        let _ = sub.shutdown(SUBSCRIBER_SHUTDOWN);
    }
}

fn now_unix_ms() -> u64 {
    u64::try_from(current_unix_millis()).unwrap_or(0)
}
