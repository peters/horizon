# Picture data in turn events

## Context

The turn recorder reads tool events to track unfinished work. A successful
picture read can carry the picture itself. Rejecting that event because of
its size discards the evidence that the tool finished. Raising the budget
for every event would also admit larger unrelated inputs.

## Decision

Keep the 1 MiB event limit. For a larger successful `view_image` result,
`agent_work::HookInput` in the core may remove one inline picture before
the normal event parser runs. Require the exact event, tool and image
shape described in the [work ledger boundary](../review/trust-boundaries/agent-work-ledger.md).
Use the existing picture byte limit for that field alone. Never open,
decode or persist the picture. Count all other bytes against the original
budget, including any copy of the value in another field. The recorder
continues to check ownership, session identity and event ordering.

## Verification

Run the following checks on a supported desktop build with synthetic input.

| Check | Expected result | Test |
| --- | --- | --- |
| Picture completion | The matching tool closes, the turn stays healthy and the next tool can run. | `inline_image_closes_its_tool_and_keeps_the_panel_healthy` and [procedure A6a](../testing/procedures/agent-attention.md#a6a--a-tool-returns-an-inline-picture) |
| Size boundary | The exact limit passes. An extra byte outside the picture fails. | `original_budget_is_inclusive_and_applies_to_every_other_byte` |
| Narrow exception | Wrong event shapes fail. Matching bytes in another field remain intact. | `allowance_only_covers_one_well_formed_image_result` and `a_matching_value_in_another_field_keeps_its_bytes` |
