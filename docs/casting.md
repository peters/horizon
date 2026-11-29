# Linux casting

Horizon can mirror a selected panel, a workspace, or its entire main window to a
modern Apple TV. Casting is Linux-only. Each panel has a Cast icon beside its
close control on supported builds, the workspace toolbar has a cast button after
**Detach**, and the root toolbar has a Cast button before **Menu**. One click on
the root toolbar Cast button opens the Cast picker for the whole window, with
every workspace and panel on screen as the source, and a click during that cast
stops it. Choosing the same control again closes the picker. Shift-click or
right-click opens the picker also while a cast runs, for that cast's own
settings and **Stop casting**. Panel icons are hidden while a panel fills the
window. Each control opens source, receiver, orientation and resolution
selection, plus status and stop controls. Each TV allows one session, including
pairing and teardown; different TVs can have independent sessions.

## Runtime and build

Casting protocol, mDNS discovery, pairing storage, and H.264 encoding are
provided by the pinned `castctl-airplay` crate from `peters/castctl`.

Install an FFmpeg build providing `libx264`. Software encoding is available in
the normal Linux build. Optional NVIDIA H.264 encoding uses the driver's NVENC
engine:

```sh
cargo build -p horizon-ui --release --features cast-nvenc
```

This feature adds no Rust GPU dependencies and does not require the CUDA toolkit
on the build machine. At runtime, it needs a usable NVIDIA driver/GPU and FFmpeg
with `h264_nvenc`; CUDA scaling additionally needs `scale_cuda` and CUDA driver
access. A bounded probe qualifies the complete scaling/encoding path at the
requested output dimensions. If CUDA scaling fails, NVENC can retain CPU
scaling; if encoding qualification fails too, software encoding is used. Status
reports the actual paths and fallback reason, with the requested resolution
unchanged.

The computer and receiver must be reachable on the local network. Discovery
uses the receiver's advertised AirPlay service. First use requires the fresh PIN
shown on the TV; subsequent starts reuse authenticated credentials stored in
private per-device files under `<horizon-home>/cast-pairings`. Settings → Remote
Devices lists remembered receivers, including offline devices. Forget removes
the selected pairing and refuses to operate while the TV has an active or
retiring session.

## UI and MCP

The UI and the public `cast` MCP tool (served by `horizon --browser-mcp`) share
the same workspace-scoped operations: `discover`, `sources`, `start`, `pair`,
`status`, `stop`, `paired`, and `forget`. An agent must run from an authorized
Horizon agent panel; another workspace's source IDs are refused. None of these
operations requires Settings to be open.

The **Entire Horizon** source is `{ "kind": "application" }`. It includes the
toolbar, sidebar, canvas and in-window dialogs. A person can start it directly
in the Cast picker, or with the root toolbar's Cast button, which opens that
picker on this source. The button uses the active workspace for the picker's
session records and for the agent approval below. It opens no picker when no
workspace is active. Agent starts require that person to select **Allow this
workspace's agents**; `sources` reports `requires_user_approval` until then.
Approval belongs to one workspace, lasts only for the current application
session, and cannot be granted through MCP. Revoking it or approving another
workspace stops agent-started application casts while preserving casts started
by the person. Switching application sessions clears approval.

Call `discover`, wait for `status.discovering` to become false, and obtain a
source from `sources`. Pass the returned source object unchanged when starting:

```json
{
  "operation": "start",
  "receiver_id": "<discovered receiver id>",
  "source": {"kind": "panel", "id": "<returned source id>"},
  "orientation": "landscape",
  "resolution": "4k"
}
```

`orientation` supports `landscape` and `portrait`; `resolution` supports `720p`,
`1080p` (default), and `4k`. Portrait swaps the encoded canvas dimensions,
preserving the source aspect ratio with black borders. It does not rotate the
physical TV. Stop the receiver before changing source, orientation or
resolution. A duplicate start cannot replace the existing session.

`status.sessions` reports the state, cumulative successfully sent `frames`,
selected `encoder`, `scaler` (`cpu` or `cuda`), `encoder_fallback`, and any
terminal `error`. The `scaler` describes the qualified encoder-output pipeline,
not all source preparation. Transmission and frame counters prove output from
Horizon, not display on the physical TV.
