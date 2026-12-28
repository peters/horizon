//! Command-line argument assembly for choosing an agent's model and effort on launch.
//!
//! Lives beside [`crate::agent_auto_mode`], which owns approval-mode launch arguments.
//! Arguments are always manipulated as a structured list (`Vec<String>`), never through
//! shell text. Approval and permission flags on a preset are never altered here.

use crate::panel::PanelKind;

/// Applies a validated `model` and `effort` choice to `args` for `kind`.
///
/// Any existing model or effort arguments in `args` (from a preset) are replaced
/// by the requested choice. Empty `model` and `effort` leave `args` unchanged.
/// When `model` is non-empty and `effort` is empty, preset effort flags are also
/// stripped so an old preset effort cannot conflict with the newly chosen model.
/// Approval and sandbox flags are preserved verbatim.
#[must_use]
pub fn apply_agent_model_args(kind: PanelKind, args: &[String], model: &str, effort: &str) -> Vec<String> {
    let model = model.trim();
    let effort = effort.trim();
    if model.is_empty() && effort.is_empty() {
        return args.to_vec();
    }
    let strip_model = !model.is_empty();
    let strip_effort = !effort.is_empty() || !model.is_empty();
    let mut out = strip_existing(kind, args, strip_model, strip_effort);
    match kind {
        PanelKind::Claude | PanelKind::Agy => {
            if !model.is_empty() {
                out.push("--model".to_owned());
                out.push(model.to_owned());
            }
            if !effort.is_empty() {
                out.push("--effort".to_owned());
                out.push(effort.to_owned());
            }
        }
        PanelKind::Codex => {
            if !model.is_empty() {
                out.push("-m".to_owned());
                out.push(model.to_owned());
            }
            if !effort.is_empty() {
                out.push("-c".to_owned());
                out.push(format!("model_reasoning_effort=\"{effort}\""));
            }
        }
        _ => {}
    }
    out
}

fn strip_existing(kind: PanelKind, args: &[String], strip_model: bool, strip_effort: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 4);
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx].as_str();
        if strip_model && is_model_flag_pair(kind, arg) {
            idx += if idx + 1 < args.len() { 2 } else { 1 };
            continue;
        }
        if strip_model && is_model_inline_flag(kind, arg) {
            idx += 1;
            continue;
        }
        if strip_effort && is_effort_flag_pair(kind, arg) {
            idx += if idx + 1 < args.len() { 2 } else { 1 };
            continue;
        }
        if strip_effort && is_effort_inline_flag(kind, arg) {
            idx += 1;
            continue;
        }
        if kind == PanelKind::Codex && matches!(arg, "-c" | "--config") {
            if let Some(next) = args.get(idx + 1).map(String::as_str)
                && ((strip_model && is_codex_config_key(next, "model"))
                    || (strip_effort && is_codex_config_key(next, "model_reasoning_effort")))
            {
                idx += 2;
                continue;
            }
        } else if kind == PanelKind::Codex
            && let Some(val) = arg.strip_prefix("-c=").or_else(|| arg.strip_prefix("--config="))
            && ((strip_model && is_codex_config_key(val, "model"))
                || (strip_effort && is_codex_config_key(val, "model_reasoning_effort")))
        {
            idx += 1;
            continue;
        }
        out.push(args[idx].clone());
        idx += 1;
    }
    out
}

fn is_model_flag_pair(kind: PanelKind, arg: &str) -> bool {
    match kind {
        PanelKind::Claude => arg == "--model",
        PanelKind::Codex | PanelKind::Agy => matches!(arg, "--model" | "-m"),
        _ => false,
    }
}

fn is_model_inline_flag(kind: PanelKind, arg: &str) -> bool {
    match kind {
        PanelKind::Claude => arg.starts_with("--model="),
        PanelKind::Codex | PanelKind::Agy => arg.starts_with("--model=") || arg.starts_with("-m="),
        _ => false,
    }
}

fn is_effort_flag_pair(kind: PanelKind, arg: &str) -> bool {
    match kind {
        PanelKind::Claude | PanelKind::Agy => arg == "--effort",
        _ => false,
    }
}

fn is_effort_inline_flag(kind: PanelKind, arg: &str) -> bool {
    match kind {
        PanelKind::Claude | PanelKind::Agy => arg.starts_with("--effort="),
        _ => false,
    }
}

fn is_codex_config_key(expr: &str, key: &str) -> bool {
    expr.trim_start()
        .strip_prefix(key)
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn builds_exact_model_and_effort_args_for_each_agent_kind() {
        assert_eq!(
            apply_agent_model_args(PanelKind::Claude, &s(&["--permission-mode", "auto"]), "opus", "high"),
            s(&["--permission-mode", "auto", "--model", "opus", "--effort", "high"])
        );
        assert_eq!(
            apply_agent_model_args(PanelKind::Codex, &s(&["--no-alt-screen"]), "gpt-6.2-sol", "medium"),
            s(&[
                "--no-alt-screen",
                "-m",
                "gpt-6.2-sol",
                "-c",
                "model_reasoning_effort=\"medium\""
            ])
        );
        assert_eq!(
            apply_agent_model_args(PanelKind::Agy, &s(&["--mode", "auto"]), "gemini-4-neon", "xhigh"),
            s(&["--mode", "auto", "--model", "gemini-4-neon", "--effort", "xhigh"])
        );
    }

    #[test]
    fn replaces_existing_preset_model_and_effort_args_without_touching_permission_flags() {
        let claude_preset = s(&[
            "--permission-mode",
            "auto",
            "--model",
            "sonnet",
            "--effort=low",
            "--verbose",
        ]);
        assert_eq!(
            apply_agent_model_args(PanelKind::Claude, &claude_preset, "opus", "max"),
            s(&[
                "--permission-mode",
                "auto",
                "--verbose",
                "--model",
                "opus",
                "--effort",
                "max"
            ])
        );
        // Choosing a new model with empty effort also strips the old preset effort.
        assert_eq!(
            apply_agent_model_args(PanelKind::Claude, &claude_preset, "haiku", ""),
            s(&["--permission-mode", "auto", "--verbose", "--model", "haiku"])
        );

        let codex_preset = s(&[
            "--approve-for-me",
            "--model=old-gpt",
            "-c",
            "model_reasoning_effort=\"low\"",
            "-c",
            "other_flag=true",
        ]);
        assert_eq!(
            apply_agent_model_args(PanelKind::Codex, &codex_preset, "gpt-6.2-astra", "high"),
            s(&[
                "--approve-for-me",
                "-c",
                "other_flag=true",
                "-m",
                "gpt-6.2-astra",
                "-c",
                "model_reasoning_effort=\"high\""
            ])
        );
    }

    #[test]
    fn empty_model_and_effort_keep_preset_args_unchanged() {
        let preset = s(&["--permission-mode", "auto", "--model", "sonnet"]);
        assert_eq!(apply_agent_model_args(PanelKind::Claude, &preset, "", ""), preset);
    }
}
