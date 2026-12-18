//! A failed hook has a red bullet. An ordinary reply can repeat both rows.

use super::{AgentKind, CellAttributes, LineFormatState, TerminalColor, TerminalLine};
use crate::reader::StyleRun;
use crate::reader::program_notices::background_notice_tool_name;

const DETAIL: &str = "hook exited with code 1";

impl LineFormatState<'_, '_> {
    pub(super) fn take_hook_notice(&mut self, rows: &[TerminalLine], idx: usize, line_no: u64) -> bool {
        if self.kind != AgentKind::Codex || rows[idx].text != "• Hook failed" {
            return false;
        }
        let Some(detail) = rows.get(idx + 1) else {
            return false;
        };
        if detail.text.strip_prefix("  └ ") != Some(DETAIL)
            || self.builder.wrap().is_wrapped(idx + 1)
            || !has_notice_style(&rows[idx], detail)
        {
            return false;
        }

        // The program uses the same notice before and after the reply.
        // Each occurrence has its own row ID. Neither identifies the event.
        self.builder.start_tool(
            background_notice_tool_name().to_owned(),
            "Hook".to_owned(),
            true,
            line_no,
        );
        self.builder.append_result("failed", "failed", line_no);
        self.builder.append_result(DETAIL, DETAIL, line_no.saturating_add(1));
        self.builder.flush();
        self.tool_has_rail = false;
        self.person_band_bg = None;
        self.boundary_rows_end = idx + 2;
        true
    }
}

fn has_notice_style(header: &TerminalLine, detail: &TerminalLine) -> bool {
    let ([bullet, label], [message]) = (header.runs.as_slice(), detail.runs.as_slice()) else {
        return false;
    };
    header.wrapped_message().is_none()
        && detail.wrapped_message().is_none()
        && bullet.start == 0
        && bullet.end == '•'.len_utf8()
        && bullet.fg == TerminalColor::Ansi(1)
        && bullet.bg == TerminalColor::DefaultBackground
        && bullet.attributes == CellAttributes::BOLD
        && bullet.link_uri.is_none()
        && is_plain(label, bullet.end, header.text.len())
        && is_plain(message, 0, detail.text.len())
}

fn is_plain(run: &StyleRun, start: usize, end: usize) -> bool {
    run.start == start
        && run.end == end
        && run.fg == TerminalColor::DefaultForeground
        && run.bg == TerminalColor::DefaultBackground
        && run.attributes.is_empty()
        && run.link_uri.is_none()
}
