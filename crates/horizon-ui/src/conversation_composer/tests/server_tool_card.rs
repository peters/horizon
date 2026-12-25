//! The card of a tool of an MCP server. Its name and its description are text of the server.

use horizon_conversation::{AgentKind, AgentState, PermissionPromptKind};

use super::ComposerProps;
use super::prompt_card::{render_texts_by_family, sample_command_prompt};

#[test]
fn the_text_of_a_server_is_plain_text_on_the_card() {
    let mut prompt = sample_command_prompt();
    prompt.kind = PermissionPromptKind::Tool;
    prompt.target = Some("demo — [**Read**](https://example.com) \u{202E}`only`\u{7} Tool: (MCP)".to_owned());
    prompt.description = Some("# Read\u{200B} [only](https://example.com)".to_owned());

    let mut props = ComposerProps::new("server_tool_card");
    props.agent_kind = Some(AgentKind::Claude);
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);
    let (_, texts) = render_texts_by_family(&props);

    let name = "demo — [**Read**](https://example.com) \\u{202E}`only`\\x07 Tool: (MCP) · Do you want to proceed?";
    assert!(texts.iter().any(|text| text == name), "{texts:?}");
    let description = "Tool description: # Read\\u{200B} [only](https://example.com)";
    assert!(texts.iter().any(|text| text == description), "{texts:?}");
}
