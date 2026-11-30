//! Strict wire-format parser for remote `tmux` watcher reports.
//!
//! Every byte parsed here comes from an untrusted remote host. A report must
//! start with `HZ\t<WATCH_FORMAT_VERSION>`, end with `Z`, stay within every
//! bound in [`super`], and contain only valid UTF-8 lines of the defined record
//! kinds (`S`, `P`, `A`, `R`, `X`). Any violation drops the whole report with a
//! typed [`ReportError`].

use super::state::WatchedAgentState;
use super::{
    MAX_COMMAND_LINES, MAX_LINE_BYTES, MAX_PANES, MAX_REPORT_BYTES, MAX_REPORT_LINES, MAX_ROWS, MAX_SESSIONS,
    WATCH_FORMAT_VERSION,
};

/// Status note reported when the machine cannot list `tmux` panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineNote {
    /// `tmux` is not installed on the remote host.
    NoTmux,
    /// `tmux` is installed, but no `tmux` server is currently running.
    NoServer,
}

impl MachineNote {
    /// Parse a note token from an `X\t<note>` line.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "no-tmux" => Some(Self::NoTmux),
            "no-server" => Some(Self::NoServer),
            _ => None,
        }
    }
}

/// Raw fields of one `tmux` pane decoded from a single report.
///
/// Transient fields (`title`, `command_lines`, `rows`) are inspected during
/// agent classification and are never retained in snapshots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneReport {
    /// `tmux` pane id (e.g. `%0`).
    pub pane: String,
    /// Raw `tmux` session name reported for this pane.
    pub session: String,
    /// Foreground process name (`#{pane_current_command}`).
    pub command: String,
    /// Current working directory (`#{pane_current_path}`).
    pub cwd: String,
    /// Pane title (`#{pane_title}`).
    pub title: String,
    /// Validated `@horizon_state` claim, if present and recognized.
    pub claim: Option<WatchedAgentState>,
    /// Up to [`MAX_COMMAND_LINES`] process command lines when an interpreter runs.
    pub command_lines: Vec<String>,
    /// Up to [`MAX_ROWS`] flattened bottom screen rows, oldest first.
    pub rows: Vec<String>,
}

/// Parsed report from one remote probe iteration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Machine note (`no-tmux` or `no-server`), if reported.
    pub note: Option<MachineNote>,
    /// Raw session names from `S\t<session>` lines.
    pub sessions: Vec<String>,
    /// Pane records from `P`/`A`/`R` lines, in report order.
    pub panes: Vec<PaneReport>,
}

/// Typed reason why an untrusted report was rejected whole.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReportError {
    /// A numeric limit in [`super`] was exceeded.
    #[error("{what} of the report exceeds limit {limit}")]
    Bound {
        /// Human-readable description of the bounded field.
        what: &'static str,
        /// Limit that was exceeded.
        limit: usize,
    },
    /// Header version did not match [`WATCH_FORMAT_VERSION`].
    #[error("report format version '{version}' is unsupported (expected {expected})")]
    Version {
        /// Version token sent by the remote host.
        version: String,
        /// Expected version for this build.
        expected: u32,
    },
    /// A line violated the record grammar.
    #[error("line {line} of report is malformed: {reason}")]
    Shape {
        /// 1-based line number within the report.
        line: usize,
        /// Explanation of the shape mismatch.
        reason: &'static str,
    },
    /// A line was not valid UTF-8.
    #[error("line {line} of report is not valid UTF-8")]
    NotUtf8 {
        /// 1-based line number within the report.
        line: usize,
    },
}

fn bound(what: &'static str, limit: usize) -> ReportError {
    ReportError::Bound { what, limit }
}

fn shape(line: usize, reason: &'static str) -> ReportError {
    ReportError::Shape { line, reason }
}

/// Parse one complete report (header first, terminator `Z` last, without newlines).
///
/// # Errors
///
/// Returns [`ReportError`] if any bound, version, UTF-8, or record-shape check fails.
pub fn parse_report(lines: &[Vec<u8>]) -> Result<Report, ReportError> {
    if lines.len() > MAX_REPORT_LINES {
        return Err(bound("line count", MAX_REPORT_LINES));
    }
    let bytes: usize = lines.iter().map(Vec::len).sum();
    if bytes > MAX_REPORT_BYTES {
        return Err(bound("total bytes", MAX_REPORT_BYTES));
    }

    let mut text = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        if line.len() > MAX_LINE_BYTES {
            return Err(bound("line byte length", MAX_LINE_BYTES));
        }
        text.push(std::str::from_utf8(line).map_err(|_| ReportError::NotUtf8 { line: index + 1 })?);
    }

    let (Some(first), Some(last)) = (text.first(), text.last()) else {
        return Err(shape(1, "report is empty"));
    };
    parse_header(first)?;
    if *last != "Z" {
        return Err(shape(text.len(), "report does not end with 'Z'"));
    }

    let mut report = Report::default();
    for (index, line) in text.iter().enumerate().take(text.len() - 1).skip(1) {
        report.apply_line(line, index + 1)?;
    }
    Ok(report)
}

fn parse_header(line: &str) -> Result<(), ReportError> {
    let fields: Vec<&str> = line.split('\t').collect();
    let ["HZ", version] = fields.as_slice() else {
        return Err(shape(1, "report must start with 'HZ\\t<version>'"));
    };
    if version.parse::<u32>().ok() != Some(WATCH_FORMAT_VERSION) {
        return Err(ReportError::Version {
            version: (*version).to_owned(),
            expected: WATCH_FORMAT_VERSION,
        });
    }
    Ok(())
}

impl Report {
    fn apply_line(&mut self, line: &str, number: usize) -> Result<(), ReportError> {
        let shape = |reason: &'static str| shape(number, reason);
        let Some((kind, rest)) = line.split_once('\t') else {
            return Err(shape("record line is missing tab separator"));
        };
        match kind {
            "P" => {
                let fields: Vec<&str> = rest.split('\t').collect();
                let [pane, session, command, cwd, title, claim] = fields.as_slice() else {
                    return Err(shape("pane record must have six tab-separated fields"));
                };
                if !is_pane_id(pane) {
                    return Err(shape("pane id must be '%' followed by digits"));
                }
                if self.panes.len() >= MAX_PANES {
                    return Err(bound("pane count", MAX_PANES));
                }
                self.panes.push(PaneReport {
                    pane: (*pane).to_owned(),
                    session: (*session).to_owned(),
                    command: (*command).to_owned(),
                    cwd: (*cwd).to_owned(),
                    title: (*title).to_owned(),
                    claim: WatchedAgentState::from_claim(claim),
                    command_lines: Vec::new(),
                    rows: Vec::new(),
                });
                Ok(())
            }
            "A" => {
                let (pane, command) =
                    pane_and_value(rest).ok_or_else(|| shape("command line record requires pane id and value"))?;
                let held = self
                    .pane_mut(pane)
                    .ok_or_else(|| shape("command line record references unknown pane"))?;
                if held.command_lines.len() >= MAX_COMMAND_LINES {
                    return Err(bound("command lines per pane", MAX_COMMAND_LINES));
                }
                held.command_lines.push(command.to_owned());
                Ok(())
            }
            "R" => {
                let (pane, row) =
                    pane_and_value(rest).ok_or_else(|| shape("screen row record requires pane id and value"))?;
                let held = self
                    .pane_mut(pane)
                    .ok_or_else(|| shape("screen row record references unknown pane"))?;
                if held.rows.len() >= MAX_ROWS {
                    return Err(bound("screen rows per pane", MAX_ROWS));
                }
                held.rows.push(row.to_owned());
                Ok(())
            }
            "S" => {
                if rest.contains('\t') {
                    return Err(shape("session record must have one field"));
                }
                if self.sessions.len() >= MAX_SESSIONS {
                    return Err(bound("session count", MAX_SESSIONS));
                }
                self.sessions.push(rest.to_owned());
                Ok(())
            }
            "X" => {
                if self.note.is_some() {
                    return Err(shape("report contains duplicate note record"));
                }
                self.note = Some(
                    MachineNote::parse(rest).ok_or_else(|| shape("note record must be 'no-tmux' or 'no-server'"))?,
                );
                Ok(())
            }
            _ => Err(shape("unknown record kind")),
        }
    }

    fn pane_mut(&mut self, pane: &str) -> Option<&mut PaneReport> {
        self.panes.iter_mut().find(|held| held.pane == pane)
    }
}

fn pane_and_value(rest: &str) -> Option<(&str, &str)> {
    let (pane, value) = rest.split_once('\t')?;
    is_pane_id(pane).then_some((pane, value))
}

fn is_pane_id(pane: &str) -> bool {
    pane.strip_prefix('%').is_some_and(|digits| {
        !digits.is_empty() && digits.len() <= 9 && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}
