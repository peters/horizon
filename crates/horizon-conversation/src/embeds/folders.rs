//! The folder and the variables that a tool command is in, followed through its own text.

use super::GLOB_CHARS;
use super::position::CommandPosition;
use super::variables::{ShellVariables, split_assignment};

/// The folder that a relative path in a tool call names a file in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum ToolDir {
    /// No `cd` came before: a relative path stays relative to the panel folder.
    #[default]
    Panel,
    /// A `cd` to this literal folder came before.
    Changed(String),
    /// A `cd` to a folder that the text does not name literally came before.
    Unknown,
}

impl ToolDir {
    /// The folder after `cd <target>`; `None` is a `cd` without an argument (the home folder).
    fn change(self, target: Option<&str>) -> Self {
        let Some(raw) = target else {
            return Self::Changed("~".to_owned());
        };
        let target = raw.trim_end_matches([';', '&', '|', ')']);
        let unknown = target.is_empty()
            || target.starts_with('-')
            || target.contains(['$', '`', '\\'])
            || target.contains(GLOB_CHARS)
            || (target.starts_with('~') && target != "~" && !target.starts_with("~/"))
            || target.split('/').any(|part| part == "..");
        if unknown {
            return Self::Unknown;
        }
        let target = if target == "/" {
            target
        } else {
            target.trim_end_matches('/')
        };
        if target.starts_with('/') || target.starts_with('~') {
            return Self::Changed(target.to_owned());
        }
        match self {
            Self::Panel => Self::Changed(target.to_owned()),
            Self::Changed(dir) => Self::Changed(join_tool_path(&dir, target)),
            Self::Unknown => Self::Unknown,
        }
    }

    /// The asset text for `candidate` in this folder, or `None` when the folder is not known.
    pub(super) fn locate(&self, candidate: &str) -> Option<String> {
        if candidate.starts_with('/') || candidate.starts_with("~/") {
            return Some(candidate.to_owned());
        }
        match self {
            Self::Panel => Some(candidate.to_owned()),
            Self::Changed(dir) => Some(join_tool_path(dir, candidate)),
            Self::Unknown => None,
        }
    }
}

fn join_tool_path(dir: &str, path: &str) -> String {
    let path = path.trim_start_matches("./");
    if dir.ends_with('/') {
        format!("{dir}{path}")
    } else {
        format!("{dir}/{path}")
    }
}

/// A shell command that changes the folder of the commands after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FolderCommand {
    Cd,
    Pushd,
    Popd,
}

impl FolderCommand {
    pub(super) fn parse(command: &str) -> Option<Self> {
        match command {
            "cd" => Some(Self::Cd),
            "pushd" => Some(Self::Pushd),
            "popd" => Some(Self::Popd),
            _ => None,
        }
    }
}

/// The folder and the variables of a command, with those that `popd` and the end of a subshell
/// go back to.
#[derive(Debug, Default)]
pub(super) struct ToolDirStack<'a> {
    pub(super) current: ToolDir,
    pushed: Vec<ToolDir>,
    pub(super) variables: ShellVariables<'a>,
    subshells: Vec<(ToolDir, usize, ShellVariables<'a>)>,
    position: CommandPosition<'a>,
}

impl<'a> ToolDirStack<'a> {
    /// Keep the variable of a `NAME=value` token and open the subshells of the token. The value
    /// of `NAME=$(command)` is not in the text, but its subshell starts and ends like any other.
    /// An assignment names no picture; the token that uses the variable does. After the command
    /// word, `NAME=value` is an argument, and a quoted token is never an assignment.
    pub(super) fn enter_token(&mut self, raw_token: &'a str, quoted: bool) -> (&'a str, usize) {
        let (body, closes) = self.enter_subshells(raw_token);
        let Some((name, value)) = split_assignment(body).filter(|_| !quoted) else {
            self.pass_word(body, quoted);
            return (body, closes);
        };
        if self.position.takes_assignment() {
            self.variables.assign(name, value);
            self.position.assigned(name);
        } else {
            self.variables.forget(name);
        }
        let command = value.strip_prefix('"').unwrap_or(value);
        if command.starts_with("$(") {
            let (body, closes) = self.enter_subshells(command);
            self.pass_word(body, quoted);
            return (body, closes);
        }
        ("", closes)
    }

    fn pass_word(&mut self, word: &str, quoted: bool) {
        for name in self.position.pass_word(word, quoted) {
            self.variables.forget(name);
        }
    }

    /// Close the subshells of a token and find where the token after `gap` stands.
    pub(super) fn end_token(&mut self, raw_token: &str, quoted: bool, closes: usize, gap: &str) {
        self.leave_subshells(closes);
        self.position.end_token(raw_token, quoted, gap);
    }

    /// Open one subshell for each leading `(` (also after `$`) and return the rest of the
    /// token with the number of subshells that its trailing `)` close.
    fn enter_subshells(&mut self, raw_token: &'a str) -> (&'a str, usize) {
        let body = raw_token
            .strip_prefix('$')
            .filter(|token| token.starts_with('('))
            .unwrap_or(raw_token);
        let inner = body.trim_start_matches('(');
        if inner.len() < body.len() {
            self.position.begin_command();
        }
        for _ in inner.len()..body.len() {
            self.subshells
                .push((self.current.clone(), self.pushed.len(), self.variables.clone()));
        }
        let closing = inner.trim_end_matches([';', '&', '|', '"']);
        let closes = closing.len() - closing.trim_end_matches(')').len();
        (inner, closes)
    }

    /// Go back to the folder from before each closed subshell. A `)` without an open
    /// subshell leaves a folder that the text does not show.
    fn leave_subshells(&mut self, closes: usize) {
        if closes > 0 {
            self.position.leave_subshell();
        }
        for _ in 0..closes {
            if let Some((dir, pushed, variables)) = self.subshells.pop() {
                self.current = dir;
                self.variables = variables;
                self.pushed.truncate(pushed);
            } else if self.current != ToolDir::Panel {
                self.current = ToolDir::Unknown;
            }
        }
    }

    pub(super) fn change(&mut self, command: FolderCommand, target: Option<&str>) {
        match (command, target) {
            (FolderCommand::Cd, target) => self.current = self.current.clone().change(target),
            (FolderCommand::Pushd, Some(target)) => {
                self.pushed.push(self.current.clone());
                self.current = self.current.clone().change(Some(target));
            }
            // A bare `pushd` swaps the two top folders of a stack that the text may not show.
            (FolderCommand::Pushd, None) => {
                self.pushed.push(self.current.clone());
                self.current = ToolDir::Unknown;
            }
            (FolderCommand::Popd, _) => self.popd(),
        }
    }

    pub(super) fn popd(&mut self) {
        self.current = self.pushed.pop().unwrap_or(ToolDir::Unknown);
    }
}
