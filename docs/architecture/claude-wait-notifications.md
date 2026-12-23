# Needs you for a Claude Code prompt without a permission event

## Context

The attention state of a `Claude` panel comes from hook events. Claude Code
sends `PermissionRequest` when it opens its usual permission prompt. In auto
mode, Claude Code 2.1.357 can open two screens without that event:

- the notice **Auto mode can't check actions in this session**, one time in a
  session;
- a permission prompt with the options **No** and **Yes** without numbers.

The agent waited, but the panel showed **Working**. No notification told the
person about it.

Claude Code sends a `Notification` event for both screens:

| Screen | `notification_type` | Time after the screen opens |
| --- | --- | --- |
| The notice | `agent_needs_input` | 5 to 6 seconds |
| The prompt without numbers | `permission_prompt` | 6 seconds after the last key |

Claude Code sends no event when the person refuses with `Esc` or **No**. After
**Yes** it sends `PostToolUse`.

## Decision

- The Claude work-hook plugin registers `Notification` for the types
  `permission_prompt` and `agent_needs_input` only.
- The event sets **Needs you** only when the turn is open and works and a tool
  call is open. A `PermissionRequest`, a question or an elicitation form that
  came before it keeps its own cause.
- The event names no tool call. The turn is thus blocked on each open call and
  continues when these calls end. A call that runs a sub-agent does not count
  when another call is open, because it stays open while its tools ask.
- The recorder stores the kind `terminal_prompt`. **Needs you** also clears
  without an event, under the [rules of the terminal state](../review/trust-boundaries/agent-work-ledger.md),
  when the reader saw a permission prompt of any form and the input box is
  back, or when Claude Code wrote a new interrupt row.
- The event is not a permission. It gives no **Allow** and does not send a key.

Reason: a hook event is a statement of the program about its own state. The
text on the screen can come from a tool or a file, so it does not set **Needs
you**.

Limits:

- **Needs you** starts about 6 seconds after the screen opens. Each key in the
  terminal starts this time again.
- An agent that was started before this change keeps its old hooks until its
  next start.
- When calls run in parallel, **Needs you** stays until each of them ends.
- Claude Code also sends `agent_needs_input` when a session in the background
  starts to wait. Such an event during a tool call shows **Needs you** on the
  panel.
- An older Horizon version cannot read a work record with the kind
  `terminal_prompt`.

## Verification

| Check | Expected result | Test |
| --- | --- | --- |
| Each of the two types during a tool call | **Needs you** until the call ends | `a_prompt_without_a_permission_event_blocks_the_turn_until_its_tool_ends` |
| A late event, or an event after `Stop` | No change | `a_late_notification_does_not_block_an_answered_or_closed_turn` |
| An event after `PermissionRequest` | The first cause stays | `a_notification_keeps_a_wait_that_another_event_announced` |
| Another type or a damaged type | No change | `a_notification_of_another_type_changes_nothing` |
| A sub-agent or parallel calls | The turn continues when the calls that can wait end | `a_prompt_of_a_sub_agent_does_not_wait_for_the_end_of_the_sub_agent`, `a_prompt_with_parallel_calls_blocks_until_each_of_them_ends` |
| The person refuses, and no event follows | **Needs you** clears after the prompt closes. A quiet screen alone does not clear it. | `a_prompt_from_a_notification_clears_after_its_screen_closes_without_a_hook`, `a_notice_that_the_reader_does_not_know_clears_on_the_interrupt_marker_of_its_answer` |
| Registered hooks | `Notification` has the matcher of the two types | the tests of `plugin_install::work_hooks` |
| Panel row | The states of [procedure A13](../testing/procedures/agent-attention.md#613-a13-claude-code-prompt-that-only-a-notification-reports) | manual procedure |
