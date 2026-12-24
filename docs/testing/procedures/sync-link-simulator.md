---
procedure: sync-link-simulator
feature: Device Sync link simulator and network impairment profiles
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync link simulator test procedure

## 1. Purpose

This procedure proves that `horizon-netsim` and the Linux `tc netem` scripts
simulate slow and unstable links repeatably between a home and an away device.

## 2. Applicability

- Candidate: builds that change `crates/horizon-netsim/**`,
  `crates/horizon-core/src/sync/subscriber/simulated_link.rs`,
  `crates/horizon-core/tests/sync/netem_qualification.rs`,
  `scripts/netsim-profiles.sh`, `scripts/netsim-shape.sh`, or
  `scripts/qualify-sync-netem.sh`.
- Platforms:
  - Userspace TCP simulator (`horizon-netsim`): Linux and macOS without root.
  - Kernel `tc netem` scripts (`qualify-sync-netem.sh` and `netsim-shape.sh`):
    Linux with `root` or `CAP_NET_ADMIN`. Dry-run checks run without root.
- This procedure does not test: TLS termination or tailnet ACL rules.

## 3. Safety

> **CAUTION:** DO NOT RUN `scripts/netsim-shape.sh apply` ON A REMOTE SSH
> INTERFACE WITHOUT AN AUTOMATIC CLEAR TIMER. A high-loss profile can block
> your shell until the timer clears the interface.

> **CAUTION:** DO NOT POINT ISOLATED TEST RUNS AT `~/.horizon`. Always use a
> temporary directory under `/tmp` for test homes and away devices.

## 4. Equipment and preconditions

- Built `horizon-netsim`, `horizon-hub`, and `horizon` executables.
- On Linux kernel netem hosts: `iproute2` (`ip`, `tc`) and the `ifb` kernel
  module with `CAP_NET_ADMIN`.
- For the two-machine task: two computers that reach each other over a local
  network or a tailnet.

## 5. Setup

1. Print the canonical profile table:

   ```bash
   horizon-netsim profiles
   ```

   Result: The table lists all nine canonical profiles (`clean`, `mid-haul`,
   `long-haul`, `satellite`, `lossy-mobile`, `blackout`, `train`, `weak-cell`,
   and `geo-satellite`) with delay, loss, rate, gap, and retry time columns.

2. Print the `tc netem` arguments for `lossy-mobile` in both directions:

   ```bash
   horizon-netsim profiles --netem lossy-mobile --direction up
   horizon-netsim profiles --netem lossy-mobile --direction down
   ```

   Result: The `up` line prints `delay 150ms 50ms loss 4% rate 1000kbit`. The
   `down` line prints `delay 150ms 50ms loss 4% rate 3000kbit`.

## 6. Tasks

### 6.1 NETSIM-01: Run the simulator between a home and an away device on one machine

1. Start a local hub or home listener on `127.0.0.1:8787` in a temporary
   directory.

   Result: The hub listens on `127.0.0.1:8787`.

2. Start `horizon-netsim` on loopback with the `long-haul` profile:

   ```bash
   horizon-netsim --listen 127.0.0.1:18787 --target 127.0.0.1:8787 --profile long-haul --seed 1 --stats-secs 5
   ```

   Result: The simulator prints `listening on 127.0.0.1:18787 -> 127.0.0.1:8787 profile=long-haul seed=1 model=2`.

3. Connect an away device to `ws://127.0.0.1:18787/sync` and type ten commands
   in a mirrored terminal panel.

   Result: Each command runs once on the home and appears once on the away
   device with about 300 ms round-trip delay.

4. Wait five seconds and examine the stats line from `horizon-netsim`.

   Result: The stats line reports `conns>=1`, nonzero `bytes` (`up` and `down`),
   `stalls`, and `gaps=0`.

5. Press `Ctrl+C` in the `horizon-netsim` terminal.

   Result: `horizon-netsim` prints a final `exit` stats line and stops with exit
   code `0`.

### 6.2 NETSIM-02: Run the simulator between two machines

1. On the away device, start `horizon-netsim` bound to loopback and pointed at
   the home address and port (`<home-addr>:8787`):

   ```bash
   horizon-netsim --listen 127.0.0.1:18787 --target <home-addr>:8787 --profile satellite --seed 7 --stats-secs 10
   ```

   Result: The simulator binds only `127.0.0.1:18787` and forwards traffic to
   `<home-addr>:8787`.

2. Point the away device sync URL at `ws://127.0.0.1:18787/sync` and work in a
   mirrored terminal for 20 seconds.

   Result: Traffic pauses for 1 to 2 seconds at the 15-second handover gap while
   the TCP connection stays open. Then it continues with no lost keystrokes.

3. Press `Ctrl+C` in the `horizon-netsim` terminal.

   Result: The final stats line reports `gaps>=1` and nonzero `bytes`.

### 6.3 NETSIM-03: Run the deterministic crate and qualification suites

1. Run the `horizon-netsim` unit tests:

   ```bash
   cargo nextest run -p horizon-netsim
   ```

   Result: All unit tests pass, including profile table checks, gap schedule,
   TCP sender model, rate limit, and shell fallback agreement. The
   tests of a dead path and of back pressure pass too.

2. Run the Sync qualification suite over `blackout`, `long-haul`, `satellite`,
   and `lossy-mobile`:

   ```bash
   cargo nextest run -p horizon-core --test sync -E 'test(netem_qualification::)'
   ```

   Result: All four integration tests pass with zero lost or duplicated
   keystrokes and full terminal convergence.

3. Run the subscriber simulated-link unit tests:

   ```bash
   cargo nextest run -p horizon-core -- simulated_link
   ```

   Result: All tests pass. The tests cover custom `LinkSpec` runs, schedules of
   1 to 16 steps with a clamped total, and reconnects at each step. They also
   cover one shared `LinkMetrics` collector across steps and the `stop`,
   `report`, and `reset` methods.

### 6.4 NETSIM-04: Dry-run and root kernel netem paths with automatic clear

1. Run both netem scripts in dry-run mode without root:

   ```bash
   ./scripts/qualify-sync-netem.sh --profile long-haul --dry-run
   ./scripts/netsim-shape.sh apply --dev eth0 --profile lossy-mobile --auto-clear-secs 60 --dry-run
   ./scripts/netsim-shape.sh status --dev eth0 --dry-run
   ./scripts/netsim-shape.sh clear --dev eth0 --dry-run
   ```

   Result: Every command exits `0`, prints the exact `ip` and `tc` commands,
   and changes no host state.

2. On a Linux host with `CAP_NET_ADMIN`, run `qualify-sync-netem.sh` with the
   `long-haul` profile:

   ```bash
   sudo ./scripts/qualify-sync-netem.sh --profile long-haul --cycles 1
   ```

   Result: The script creates isolated namespaces, applies
   `delay 150ms 20ms loss 0.5%`, passes `external_hub_netem_qualification_harness`,
   and removes all namespaces on exit.

3. On a Linux host with `CAP_NET_ADMIN`, shape a test interface with a short
   automatic clear timeout:

   ```bash
   sudo ./scripts/netsim-shape.sh apply --dev <iface> --profile long-haul --auto-clear-secs 15
   sudo ./scripts/netsim-shape.sh status --dev <iface>
   ```

   Result: `status` shows `netem delay 150ms 20ms loss 0.5%` on egress and on
   the `hzifb-*` ingress device, plus an active auto-clear timer PID.

4. Wait 17 seconds and run `status` again:

   ```bash
   sudo ./scripts/netsim-shape.sh status --dev <iface>
   ```

   Result: The automatic timer cleared both qdiscs, removed the `hzifb-*`
   device, and reports `auto-clear timer: none`.

### 6.5 NETSIM-05: Make a link silent and dead on command

1. Start a TCP echo server and the simulator in one terminal:

   ```bash
   python3 -c "
   import socket, threading
   def echo(c):
       while data := c.recv(4096):
           c.sendall(data)
   s = socket.create_server(('127.0.0.1', 18800))
   while True:
       threading.Thread(target=echo, args=(s.accept()[0],), daemon=True).start()
   " &
   horizon-netsim --listen 127.0.0.1:18801 --target 127.0.0.1:18800 --profile long-haul --stats-secs 0
   ```

   Result: The simulator prints its `listening on` line.

2. In a second terminal, connect with `nc 127.0.0.1 18801`. Type `one` and press
   Enter.

   Result: `one` comes back after about 300 ms.

3. In the simulator terminal, type `freeze` and press Enter. In the second
   terminal, type `two` and press Enter. Wait 5 seconds.

   Result: The simulator prints `ok freeze`. The text `two` does not come back,
   and `nc` stays open.

4. Type `unfreeze` in the simulator terminal.

   Result: The simulator prints `ok unfreeze`. The text `two` comes back at the
   next try of the sender. This wait is not longer than the freeze and 1 second.

5. Type `strand` in the simulator terminal. Then type `three` in the second
   terminal. Wait 5 seconds.

   Result: `three` does not come back, and `nc` stays open.

6. In a third terminal, connect with `nc 127.0.0.1 18801` and type `four`.

   Result: `four` comes back. The connection in the second terminal stays
   silent.

7. Type `stats` in the simulator terminal.

   Result: The answer starts with `ok stats` and ends with
   `live=1 stranded=1 frozen=false model=2`.

8. Type `profile no-such-link` in the simulator terminal.

   Result: The answer starts with `error`, and the third terminal still works.

9. Press `Ctrl+C` in the simulator terminal and stop the echo server with
   `kill %1`.

   Result: Both `nc` programs stop.

### 6.6 NETSIM-06: Measure the time of data on a slow link

1. Start a server that sends 16 KiB, and the simulator, in one terminal:

   ```bash
   python3 -c "
   import socket
   s = socket.create_server(('127.0.0.1', 18800))
   while True:
       s.accept()[0].sendall(bytes(16384))
   " &
   horizon-netsim --listen 127.0.0.1:18801 --target 127.0.0.1:18800 --profile weak-cell --seed 1 --stats-secs 0
   ```

   Result: The first line of the simulator ends with `model=2`.

2. In a second terminal, measure nine connections:

   ```bash
   python3 -c "
   import socket, time
   times = []
   for _ in range(9):
       start = time.monotonic()
       with socket.create_connection(('127.0.0.1', 18801)) as c:
           left = 16384
           while left > 0:
               left -= len(c.recv(left))
       times.append(round((time.monotonic() - start) * 1000))
   print(sorted(times))
   "
   ```

   Result: The middle value is 1400 to 2100 ms. This includes 600 ms for the
   connection setup, 690 ms for the rate and 200 ms for the delay. A lost packet
   makes some values larger.

3. Press `Ctrl+C` in the simulator terminal and stop the server with `kill %1`.

   Result: Both programs stop.

## 7. Pass criteria

- `NETSIM-01`, `NETSIM-03`, `NETSIM-05` and `NETSIM-06` pass on Linux and macOS without root.
- `NETSIM-04` step 1 (`--dry-run`) passes without root.
- `NETSIM-04` steps 2 to 4 pass on a Linux host with `CAP_NET_ADMIN`.
- No keystroke is lost or duplicated under any profile.

## 8. Cleanup

1. Stop any running `horizon-netsim` process and remove temporary `/tmp` test
   directories.

   Result: No simulator process or temporary directory remains.

2. If you ran `netsim-shape.sh apply` on a host, run `clear` on that interface:

   ```bash
   sudo ./scripts/netsim-shape.sh clear --dev <iface>
   ```

   Result: Both egress and ingress shaping are removed and the auto-clear timer
   is stopped.

## 9. Record of results

Put the results in the pull request or in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). Keep private evidence out of the
repository.
