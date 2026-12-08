//! Static per-agent slash command tables and model command mapping derived
//! strictly from recorded fixtures and documented commands in this repository.
//!
//! No network access and no reading of agent configuration files. Agent kinds
//! without recorded slash commands return an empty slice so `/` stays plain text.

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
        AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => &[],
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
        AgentKind::Claude | AgentKind::Codex | AgentKind::Agy => Some("/model"),
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        for kind in [AgentKind::KiloCode, AgentKind::Pi, AgentKind::Grok] {
            assert!(slash_commands_for_agent(kind).is_empty());
            assert!(filter_slash_commands(kind, "/").is_empty());
            assert_eq!(model_command_for_agent(kind), None);
        }

        assert_eq!(model_command_for_agent(AgentKind::Claude), Some("/model"));
        assert_eq!(model_command_for_agent(AgentKind::Codex), Some("/model"));
        assert_eq!(model_command_for_agent(AgentKind::Agy), Some("/model"));
        assert_eq!(model_command_for_agent(AgentKind::OpenCode), None);
    }
}
