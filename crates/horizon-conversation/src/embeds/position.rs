//! Where a token of a tool command stands: only a token before the command word sets a variable.

/// Words that a command word can still follow.
const LEADING_WORDS: [&str; 11] = [
    "if", "then", "elif", "else", "while", "until", "do", "!", "{", "time", "export",
];

/// The position in the current simple command. A text that this scan cannot follow, such as a
/// here-document or an open quote, has no command position.
#[derive(Debug)]
pub(super) struct CommandPosition<'a> {
    before_command: bool,
    in_quote: bool,
    in_here_document: bool,
    assigned: Vec<&'a str>,
}

impl Default for CommandPosition<'_> {
    fn default() -> Self {
        Self {
            before_command: true,
            in_quote: false,
            in_here_document: false,
            assigned: Vec::new(),
        }
    }
}

impl<'a> CommandPosition<'a> {
    pub(super) fn takes_assignment(&self) -> bool {
        self.before_command && !self.in_quote && !self.in_here_document
    }

    pub(super) fn begin_command(&mut self) {
        self.before_command = true;
        self.assigned.clear();
    }

    pub(super) fn assigned(&mut self, name: &'a str) {
        self.assigned.push(name);
    }

    /// Pass a word that is not an assignment. The result holds the names that the text set only
    /// for this command, as in `NAME=value command`.
    pub(super) fn pass_word(&mut self, word: &str, quoted: bool) -> Vec<&'a str> {
        let separator = !quoted && word.trim_end_matches([';', '&', '|']).is_empty();
        if separator || (!quoted && LEADING_WORDS.contains(&word)) {
            return Vec::new();
        }
        self.before_command = false;
        std::mem::take(&mut self.assigned)
    }

    pub(super) fn leave_subshell(&mut self) {
        self.before_command = false;
        self.assigned.clear();
    }

    /// End a token. `gap` is the text between this token and the next one.
    pub(super) fn end_token(&mut self, raw_token: &str, quoted: bool, gap: &str) {
        if !quoted {
            let quote_marks = raw_token.matches(['\'', '"']).count();
            self.in_quote ^= quote_marks % 2 == 1;
            self.in_here_document |= raw_token.contains("<<") && !raw_token.contains("<<<");
        }
        if gap.contains('\n') || (!quoted && raw_token.ends_with([';', '&', '|'])) {
            self.begin_command();
        }
    }
}
