---
procedure: kitty-keyboard-protocol
feature: kitty keyboard protocol
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Kitty keyboard protocol test procedure

## 1. Purpose

This procedure proves that Horizon encodes Kitty keyboard protocol sequences correctly for functional keys, modifier bits, macOS Command and Linux Super chords, keypad keys, and remapped functional keys, and that a panel stays alive after 8200 keyboard mode pushes.

## 2. Applicability

- Candidate: builds that include the pinned `alacritty_terminal` revision and the Kitty keyboard protocol encoder changes.
- Platforms: Linux and macOS.
- This procedure does not test: Kitty keyboard mode query (`CSI ? u`) responses or the Kitty graphics protocol.

## 3. Equipment and preconditions

- A built Horizon binary (`cargo build` or `cargo run --release`).
- A shell that can run `printf` and `stty` inside a Horizon terminal panel.

## 4. Setup

1. Start Horizon and open a local Shell panel.

   Result: The Shell panel opens and shows a command prompt.

## 5. Tasks

### 5.1 KKP-1 — Replay 8200 keyboard mode pushes

1. Run the regression tests in `horizon-core`:

   ```bash
   cargo test -p horizon-core --lib terminal::replay
   ```

   Result: `replaying_8200_kitty_keyboard_mode_pushes_keeps_terminal_alive` and `spawning_panel_with_8200_replayed_kitty_keyboard_pushes_stays_alive` pass.

### 5.2 KKP-2 — Verify disambiguated keys, Super/Command chords, and keypad keys

1. Inside the Shell panel, enable Kitty keyboard disambiguation and inspect raw bytes:

   ```bash
   printf '\033[>1u'; stty raw -echo; od -An -tx1 -N 27; stty sane; printf '\033[<u\n'
   ```

   Result: The terminal waits for raw key input.

2. Press `Escape`, `Ctrl+C`, `Super+A` (Linux) or `Command+A` (macOS), and keypad `0`.

   Result: The hex dump shows `1b 5b 32 37 75` (`\x1b[27u`), `1b 5b 39 39 3b 35 75` (`\x1b[99;5u`), `1b 5b 39 37 3b 39 75` (`\x1b[97;9u`), and `1b 5b 35 37 33 39 39 75` (`\x1b[57399u`).

### 5.3 KKP-3 — Verify conformance table and agent defaults

1. Run the encoder conformance tests and agent capability tests:

   ```bash
   cargo test -p horizon-ui --bin horizon -- input::
   cargo test -p horizon-core --lib agents::tests
   ```

   Result: `kitty_keyboard_protocol_conformance_table`, `standalone_media_and_modifier_functional_keys_follow_kitty_mode_rules`, and `all_builtin_agents_enable_kitty_keyboard_protocol` pass.

## 6. Pass criteria

- All tasks 5.1, 5.2, and 5.3 produce the stated results with zero failures.

## 7. Cleanup

1. Close the test Shell panel.

   Result: The panel closes cleanly with no leftover processes.

## 8. Record of results

Put the test results in the pull request. Keep private evidence out of the repository.
