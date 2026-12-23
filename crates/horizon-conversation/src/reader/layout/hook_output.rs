//! Output rows below the `└` row of a Codex hook.

/// The indentation of the open `└` row, while its output continues.
#[derive(Default)]
pub(super) struct HookOutput(Option<usize>);

impl HookOutput {
    pub(super) fn end(&mut self) {
        self.0 = None;
    }

    /// Whether the row starts or continues the output of a hook. A row that is
    /// not deeper than the `└` row ends the output.
    pub(super) fn owns(&mut self, out: &[String], idx: usize, body: &str, indent: usize) -> bool {
        if body.starts_with("└ ") && indent > 0 && indent <= 4 && is_preceded_by_codex_bullet(out, idx) {
            self.0 = Some(indent);
            return true;
        }
        self.0 = self.0.filter(|&hook_indent| indent > hook_indent);
        self.0.is_some()
    }
}

fn is_preceded_by_codex_bullet(lines: &[String], idx: usize) -> bool {
    let start = idx.saturating_sub(2);
    (start..idx)
        .rev()
        .find(|&j| !lines[j].trim().is_empty())
        .is_some_and(|prev| {
            let trimmed = lines[prev].trim_start_matches(' ');
            trimmed.starts_with("• ") || trimmed.starts_with("● ")
        })
}
