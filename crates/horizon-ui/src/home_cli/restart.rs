//! `horizon home restart`: a planned restart of the running home after a drain
//! period, its cancel, and its status.

use std::time::Duration;

use horizon_core::HorizonHome;
use horizon_core::restart_drain::{RestartNotice, clean_reason, parse_drain, when_text};

use super::ipc::{ControlRequest, ControlResponse, send_control_request};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RestartArgs {
    Drain { drain: Duration, reason: Option<String> },
    Cancel,
    Status,
}

/// The state of the restart drain of a running home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestartView {
    pub notice: Option<RestartNotice>,
    pub working_agents: u64,
    pub restarting: bool,
    pub now_ms: u64,
}

#[derive(Debug, Default)]
pub(crate) struct RestartParse {
    drain: Option<Duration>,
    reason: Option<String>,
    cancel: bool,
    status: bool,
}

impl RestartParse {
    pub(crate) fn flag<I: Iterator<Item = String>>(&mut self, flag: &str, args: &mut I) -> Result<(), String> {
        match flag {
            "--drain" => {
                let raw = args.next().ok_or_else(|| "--drain requires a value".to_owned())?;
                self.drain = Some(parse_drain(&raw).map_err(|error| format!("invalid --drain '{raw}': {error}"))?);
            }
            "--reason" => {
                let raw = args.next().ok_or_else(|| "--reason requires a value".to_owned())?;
                self.reason = clean_reason(&raw).map_err(|error| format!("invalid --reason: {error}"))?;
            }
            "--cancel" => self.cancel = true,
            "--status" => self.status = true,
            other => return Err(format!("unexpected argument '{other}' for 'horizon home restart'")),
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<RestartArgs, String> {
        if self.reason.is_some() && self.drain.is_none() {
            return Err("--reason requires --drain".into());
        }
        match (self.drain, self.cancel, self.status) {
            (Some(drain), false, false) => Ok(RestartArgs::Drain {
                drain,
                reason: self.reason,
            }),
            (None, true, false) => Ok(RestartArgs::Cancel),
            (None, false, true) => Ok(RestartArgs::Status),
            (None, false, false) => {
                Err("horizon home restart requires --drain <duration>, --cancel or --status".into())
            }
            _ => Err("use only one of --drain, --cancel and --status".into()),
        }
    }
}

pub(crate) fn execute_restart(horizon_home: &HorizonHome, args: &RestartArgs) -> Result<(), String> {
    let request = match args {
        RestartArgs::Drain { drain, reason } => ControlRequest::RestartDrain {
            drain_ms: u64::try_from(drain.as_millis()).unwrap_or(u64::MAX),
            reason: reason.clone(),
        },
        RestartArgs::Cancel => ControlRequest::RestartCancel,
        RestartArgs::Status => ControlRequest::RestartStatus,
    };
    match send_control_request(horizon_home, &request) {
        Ok(ControlResponse::Restart(view)) if matches!(args, RestartArgs::Drain { .. }) => {
            print!("{}", format_requested(&view));
            Ok(())
        }
        Ok(ControlResponse::Restart(view)) if matches!(args, RestartArgs::Status) => {
            print!("{}", format_status(&view));
            Ok(())
        }
        Ok(ControlResponse::RestartCancelled(notice)) if matches!(args, RestartArgs::Cancel) => {
            println!("Cancelled the restart{}.", reason_suffix(&notice));
            Ok(())
        }
        Ok(_) => Err("unexpected control response for 'horizon home restart'".into()),
        Err(error) => Err(error.to_string()),
    }
}

fn reason_suffix(notice: &RestartNotice) -> String {
    notice
        .reason
        .as_deref()
        .map_or_else(String::new, |reason| format!(" ({reason})"))
}

pub(crate) fn format_requested(view: &RestartView) -> String {
    let Some(notice) = &view.notice else {
        return format_status(view);
    };
    format!(
        "{}\n\
         Agent panels that work now: {}.\n\
         Each agent gets the notice at its next tool call or prompt.\n\
         Cancel with: horizon home restart --cancel\n",
        restart_line(notice, view.now_ms),
        view.working_agents,
    )
}

/// `Horizon home restarts in 3 min (reason), or earlier when no agent panel
/// works.`, or `Horizon home restarts now (reason).` when no time is left.
fn restart_line(notice: &RestartNotice, now_ms: u64) -> String {
    let remaining = notice.remaining(now_ms);
    let reason = reason_suffix(notice);
    if remaining.is_zero() {
        format!("Horizon home restarts now{reason}.")
    } else {
        format!(
            "Horizon home restarts {}{reason}, or earlier when no agent panel works.",
            when_text(remaining)
        )
    }
}

pub(crate) fn format_status(view: &RestartView) -> String {
    if view.restarting {
        return "Horizon home restarts now.\n".to_owned();
    }
    match &view.notice {
        None => "No restart is pending.\n".to_owned(),
        Some(notice) => format!(
            "A restart is pending: {}\nAgent panels that work now: {}.\n",
            restart_line(notice, view.now_ms),
            view.working_agents,
        ),
    }
}
