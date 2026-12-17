# Work after Stop shows as Working

## Context

The turn recorder closes a `Claude` turn at `Stop` as `Finished`. `Claude Code`
can start a new turn without `UserPromptSubmit`. A message from another session
starts a turn in this way, and the new turn keeps the prompt ID of the turn
before it. The first sign of that turn is a tool event of the main agent with
the old prompt ID after `Stop`.

Before this decision, the recorder kept `Finished` for that turn. The panel
showed **Done** or **Idle** while the agent ran tools. The phone, the board and
the agent update wait read the same state, so an update could restart the
panel while the agent worked.

## Decision

- `TurnLedger::shown_state` gives `Working` when the closed turn has a later
  tool, permission or elicitation event of the main agent with the same prompt
  ID (`StopReview::PossibleContinuation`) and no deliberate exit. In all other
  cases it gives `state`.
- Attention reads `shown_state`, not `state`: the badge, the title, the board,
  the phone and the agent update wait show **Working** until the next `Stop`,
  `StopFailure` or interrupt of that turn. The change time of the ledger moves
  when the shown state changes, so the panel shows the time that the agent
  started to work again.
- `state` stays `Finished`. Restart and resume decisions in `agent_work::policy`
  keep their rules: a late event does not prove a turn that a restart can
  resume.

Reason: the event comes from the main agent of the same session, so the agent
works. A sub-agent event after `Stop` does not change `stop_review`, so a
background sub-agent keeps **Background** or **Done**.

Limits:

- A permission or elicitation request in the continued turn shows **Working**,
  not **Needs you**, because the recorder does not open a blocker on a closed
  turn.
- A turn that starts with a new prompt ID and no `UserPromptSubmit`, for
  example from a task notification, is not part of this decision.
- The process check of the agent update (a busy child process keeps the panel)
  is a separate guard in [the agent update ADR](agent-updates.md).

## Verification

| Check | Expected result | Test |
| --- | --- | --- |
| Main agent tool after `Stop` | The panel shows **Working** from the tool event. The ledger keeps `Finished`. The next `Stop` gives **Done** with the time of that `Stop`. | `a_main_agent_tool_call_after_stop_shows_working_until_the_next_stop` and [procedure A12](../testing/procedures/agent-attention.md#612-a12-claude-code-turn-from-another-session-after-stop) |
| Sub-agent tool after `Stop` | The panel keeps **Done** and the time of `Stop`. | `a_main_agent_tool_call_after_stop_shows_working_until_the_next_stop` |
| Interrupt in the continued turn | The panel shows **Done**. | `a_main_agent_tool_call_after_stop_shows_working_until_the_next_stop` |
| Ledger change time | The change time moves to the tool event and then to the next `Stop`. | `post_stop_activity_is_only_ambiguity_and_requires_the_same_prompt` |
| Restart policy | Restart and resume decisions do not change. | the `agent_work::policy` tests |
