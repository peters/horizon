# Test procedure: Device Sync conversation stream (`conversation-v1`)

This procedure verifies the `conversation-v1` capability.

## Automated checks

### CONVO-SYNC-01: Protocol wire schema, bounds, chunking, and old-peer compatibility

Run the protocol test suite:

```bash
cargo nextest run --locked -p horizon-sync-protocol --test conversation_v1
```

Confirm all 10 tests pass:

- Round-trip and lossless model conversion for every block, node, inline, code
  token, embed, and question type.
- Golden byte stability for all six messages (fields `90` to `95`).
- Multi-chunk `ConversationFull` splitting (up to `16` chunks) and oversized
  `ConversationDelta` fallback.
- Boundary checks for every `DocumentLimits` constant, disallowed link target,
  unused variant field, and invalid revision or chunk index.
- Fuzz-like truncated, oversized, and random payloads never panic.
- Capability negotiation and older-peer `WireCodecError::EmptyEnvelope`
  behavior.
