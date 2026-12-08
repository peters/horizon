# Test procedure: Device Sync conversation stream (`conversation-v1`)

This procedure verifies the `conversation-v1` capability.

## Automated checks

### CONVO-SYNC-01: Protocol wire schema, bounds, chunking, and old-peer compatibility

Run the protocol test suite:

```bash
cargo nextest run --locked -p horizon-sync-protocol --test conversation_v1
```

Confirm all 15 tests pass:

- Round-trip and lossless model conversion for every block, node, inline, code
  token, embed, and question type.
- Golden byte stability for all six messages (fields `90` to `95`).
- Multi-chunk `ConversationFull` splitting (up to `16` chunks), exact size
  boundary handling, linear-time packing at `MAX_BLOCKS`, and oversized
  `ConversationDelta` fallback.
- Bounded in-order chunk reassembly round-trip equality and refusal of
  out-of-order, duplicate, or over-limit chunks without growing memory.
- Boundary checks for every `DocumentLimits` constant, disallowed link target,
  unused variant field, and invalid revision or chunk index.
- Fuzz-like truncated, oversized, and random payloads never panic.
- Capability negotiation and older-peer `WireCodecError::EmptyEnvelope`
  behavior.

### CONVO-SYNC-02: Hub RAM-only relay, isolation, direction, per-device limits, and loss-free queue bounds

Run the hub relay integration tests and outbound queue unit/property tests:

```bash
cargo nextest run --locked -p horizon-hub --test conversation_relay
cargo nextest run --locked -p horizon-hub --lib conversation
```

Confirm all 8 tests pass (5 integration tests in `tests/conversation_relay.rs`
and 3 unit/property tests in `src/conversation/outbound.rs`):

- Full, delta, and resync relay between a home node and an away device
  (including `View & approve` role), with immediate `ConversationUnsubscribe`
  to the home on device revocation and zero SQLite persistence.
- Capability isolation for an older home node without `conversation-v1`
  (replying `ConversationFallback::Unavailable`) and fatal `policy_violation`
  on wrong-direction frames.
- Per-panel bounded outbound state (`8` deltas per panel, `32` data frames,
  `8 MiB`, and `128` tracked panels per session): overflow on a noisy panel
  keeps an idle panel's delta and `ConversationFallback::PanelClosed` intact,
  emits one `ConversationResync` (`last_revision = 0`) for the overflowing
  panel, and resumes a consistent state after the home sends a fresh full
  document.
- Randomized property test across interleavings of full documents, deltas,
  fallbacks, closes, and slow/fast drains asserting zero silent gaps,
  convergence to the home's latest state (or explicit resync/fallback), and
  strict frame/byte/panel bounds.
- Per-device subscription (`64`) and control rate (`128` per `10` s) limits
  shared across multiple sessions of one device, released on session close and
  immediate device revocation (with delivery stopping at once), and isolated
  between independent devices.
