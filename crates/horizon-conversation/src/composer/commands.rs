//! Static per-agent slash command tables and model command mapping.
//!
//! No network access and no reading of agent configuration files. Agent kinds
//! without supported slash commands return an empty slice so `/` stays plain text.
//!
//! Evidence per agent kind:
//! - `Claude`:
//!   - `/help`, `/status`: Claude Code public documentation (`https://code.claude.com/docs/en/slash-commands`).
//!   - `/model`, `/effort`: Claude Code public documentation and `horizon-core::sync::agent_model_switch`.
//!   - `/rc`: recorded in real Claude Code fixtures `c17-input-draft.txt` and `c17-notices.txt`.
//!   - `/clear`: recorded in the real Claude Code fixtures `claude-2-1-358-clear-menu-*.txt`. Only
//!     [`clear_command_for_agent`] gives it, so the popup list does not offer it.
//! - `Codex`:
//!   - `/model`: `OpenAI` Codex CLI public documentation (`https://developers.openai.com/codex/cli/slash-commands`)
//!     and `horizon-core::sync::agent_model_switch`.
//!   - `/clear`: recorded in the real Codex fixtures `codex-0-180-0-clear-menu-*.txt`. Not in the popup list, as above.
//! - `Agy`:
//!   - `/plan`: recorded in real Agy fixtures `c18-agy.txt` and `c18-agy-draft.txt`.
//!   - `/config`: recorded in real Agy fixture `c22-agy-tip-interrupted.txt`.
//!   - `/model`: verified in `horizon-core::sync::agent_model_switch`.
//! - `OpenCode`:
//!   - `/connect`: recorded in real `OpenCode` fixture `c18-opencode-wide.txt` (`Connect provider /connect`).
//!   - No `/model` command is recorded (`OpenCode` exposes `ctrl+p commands` in `c18-opencode*.txt` and
//!     `c20-opencode-layout.txt`).
//! - `KiloCode`, `Pi`, `Grok`:
//!   - No slash commands are recorded in the repository fixtures (`c18-kilo*.txt` uses `ctrl+p commands`;
//!     `c18-pi*.txt` and `c18-grok*.txt` show no slash commands).
//!
//! Limitation on the interactive `/model` menu:
//! - No real recording of an interactive `/model` picker menu exists in the repository fixtures yet.
//!   Clicking the model control sends `/model` (for `Claude`, `Codex`, and `Agy`) through the checked
//!   delayed-write path and leaves menu selection to the agent's own UI.

use crate::AgentKind;

/// One slash command supported by an agent kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SlashCommand {
    /// Command syntax inserted into the composer draft (for example `"/model"`).
    pub name: &'static str,
    /// Short description shown beside the command in the popup list.
    pub description: &'static str,
}

const CLAUDE_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/help",
        description: "Show help",
    },
    SlashCommand {
        name: "/status",
        description: "Show current setup",
    },
    SlashCommand {
        name: "/model",
        description: "Change model",
    },
    SlashCommand {
        name: "/effort",
        description: "Change effort level",
    },
    SlashCommand {
        name: "/rc",
        description: "Toggle remote control",
    },
];

const CODEX_COMMANDS: &[SlashCommand] = &[SlashCommand {
    name: "/model",
    description: "Change model",
}];

const AGY_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/plan",
        description: "Toggle plan mode",
    },
    SlashCommand {
        name: "/config",
        description: "Open configuration",
    },
    SlashCommand {
        name: "/model",
        description: "Change model",
    },
];

const OPENCODE_COMMANDS: &[SlashCommand] = &[SlashCommand {
    name: "/connect",
    description: "Connect provider",
}];

const PI_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/model",
        description: "Change model",
    },
    SlashCommand {
        name: "/thinking",
        description: "Change thinking level",
    },
];

/// Return the static slash-command table recorded for `kind`.
///
/// Kinds without recorded commands return an empty slice; the composer shows
/// no popup for them and treats `/` as plain text.
#[must_use]
pub const fn slash_commands_for_agent(kind: AgentKind) -> &'static [SlashCommand] {
    match kind {
        AgentKind::Claude => CLAUDE_COMMANDS,
        AgentKind::Codex => CODEX_COMMANDS,
        AgentKind::Agy => AGY_COMMANDS,
        AgentKind::OpenCode => OPENCODE_COMMANDS,
        AgentKind::Pi => PI_COMMANDS,
        AgentKind::KiloCode | AgentKind::Grok => &[],
    }
}

/// Filter `slash_commands_for_agent(kind)` for a composer draft starting with `/`.
///
/// Returns an empty list when `draft` does not start with `/`, contains any
/// whitespace (meaning the user moved past the command token), or `kind` has
/// no recorded commands. Prefix matches are ordered ahead of substring matches.
#[must_use]
pub fn filter_slash_commands(kind: AgentKind, draft: &str) -> Vec<SlashCommand> {
    if !draft.starts_with('/') || draft.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    let table = slash_commands_for_agent(kind);
    if table.is_empty() {
        return Vec::new();
    }
    let needle = draft.to_ascii_lowercase();
    let mut prefix_hits = Vec::new();
    let mut contains_hits = Vec::new();
    for &cmd in table {
        let lower = cmd.name.to_ascii_lowercase();
        if lower.starts_with(&needle) {
            prefix_hits.push(cmd);
        } else if lower.contains(&needle[1..]) {
            contains_hits.push(cmd);
        }
    }
    prefix_hits.extend(contains_hits);
    prefix_hits
}

/// Return the agent's own model-picker command when recorded for `kind`.
#[must_use]
pub const fn model_command_for_agent(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::Claude | AgentKind::Codex | AgentKind::Agy | AgentKind::Pi => Some("/model"),
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Grok => None,
    }
}

/// Whether `text` starts with a slash command, such as `/compact`.
///
/// A path such as `/etc/hosts` is not a command, because its first word holds
/// a second slash.
#[must_use]
pub fn is_slash_command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .and_then(|word| word.strip_prefix('/'))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// The command that makes an agent of `kind` forget its conversation (CONV-335).
///
/// `None` means that no recording of the real program proves the command yet, so Horizon offers no **Clear context**.
#[must_use]
pub const fn clear_command_for_agent(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::Claude | AgentKind::Codex => Some("/clear"),
        AgentKind::Agy | AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => None,
    }
}

/// What a person learns before an agent of `kind` clears its context (CONV-335).
///
/// Claude Code tells its hooks about the new conversation, so Horizon can keep the old messages. Codex erases them from
/// its terminal, and Horizon loses them. `runs_no_hooks`: Horizon knows that its hooks do not run in this panel, so it
/// cannot promise more for Claude Code than for Codex.
#[must_use]
pub const fn clear_context_effect(kind: AgentKind, runs_no_hooks: bool) -> &'static str {
    match kind {
        AgentKind::Claude if !runs_no_hooks => "The agent forgets this conversation. You can still read it here.",
        _ => "The agent forgets this conversation. The messages also disappear here.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_agent_with_a_proved_command_can_clear_its_context() {
        for kind in [AgentKind::Claude, AgentKind::Codex] {
            assert_eq!(clear_command_for_agent(kind), Some("/clear"), "{kind:?}");
            let offered = slash_commands_for_agent(kind)
                .iter()
                .any(|command| command.name == "/clear");
            assert!(
                !offered,
                "{kind:?}: the popup list asks nothing before it runs a command"
            );
        }
        for kind in [
            AgentKind::Agy,
            AgentKind::OpenCode,
            AgentKind::KiloCode,
            AgentKind::Pi,
            AgentKind::Grok,
        ] {
            assert_eq!(clear_command_for_agent(kind), None, "{kind:?}");
        }
    }

    #[test]
    fn clear_context_promises_the_old_messages_only_when_the_hooks_of_claude_can_run() {
        let stays = "The agent forgets this conversation. You can still read it here.";
        let gone = "The agent forgets this conversation. The messages also disappear here.";
        assert_eq!(clear_context_effect(AgentKind::Claude, false), stays);
        assert_eq!(clear_context_effect(AgentKind::Claude, true), gone);
        assert_eq!(clear_context_effect(AgentKind::Codex, false), gone);
        assert_eq!(clear_context_effect(AgentKind::Codex, true), gone);
    }

    #[test]
    fn filter_matches_prefixes_and_hides_for_kinds_without_recorded_commands() {
        let claude_all = filter_slash_commands(AgentKind::Claude, "/");
        assert_eq!(claude_all.len(), CLAUDE_COMMANDS.len());

        let claude_m = filter_slash_commands(AgentKind::Claude, "/mo");
        assert_eq!(claude_m.len(), 1);
        assert_eq!(claude_m[0].name, "/model");

        let claude_sub = filter_slash_commands(AgentKind::Claude, "/ta");
        assert_eq!(claude_sub.len(), 1);
        assert_eq!(claude_sub[0].name, "/status");

        assert!(filter_slash_commands(AgentKind::Claude, "/model sonnet").is_empty());
        assert!(filter_slash_commands(AgentKind::Claude, "hello").is_empty());

        for kind in [AgentKind::KiloCode, AgentKind::Grok] {
            assert!(slash_commands_for_agent(kind).is_empty());
            assert!(filter_slash_commands(kind, "/").is_empty());
            assert_eq!(model_command_for_agent(kind), None);
        }

        let pi_cmds = filter_slash_commands(AgentKind::Pi, "/");
        assert_eq!(pi_cmds.len(), PI_COMMANDS.len());
        assert_eq!(filter_slash_commands(AgentKind::Pi, "/th")[0].name, "/thinking");

        assert_eq!(model_command_for_agent(AgentKind::Claude), Some("/model"));
        assert_eq!(model_command_for_agent(AgentKind::Codex), Some("/model"));
        assert_eq!(model_command_for_agent(AgentKind::Agy), Some("/model"));
        assert_eq!(model_command_for_agent(AgentKind::Pi), Some("/model"));
        assert_eq!(model_command_for_agent(AgentKind::OpenCode), None);
    }

    #[test]
    fn a_command_is_one_slash_word_and_a_path_is_text() {
        for text in ["/compact", "  /model sonnet", "/plugin:run now", "/a\nsecond line"] {
            assert!(is_slash_command(text), "{text:?}");
        }
        for text in ["", "/", "/ note", "/srv/notes.txt is ready", "use /compact", "a/b"] {
            assert!(!is_slash_command(text), "{text:?}");
        }
    }
}
