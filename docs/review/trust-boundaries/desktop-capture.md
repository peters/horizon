---
applyTo: "crates/horizon-desktop/**"
---

# Local desktop capture

The caller must authorize the display and output before it starts a watch.
A name selects an output. It does not prove consent or identity. Keep
the environment and the local compositor under the control of the host.
Never let a remote peer set the socket path or select an output.

- Require `WAYLAND_DISPLAY`. A relative name needs an absolute
  `XDG_RUNTIME_DIR`. Reject an inherited `WAYLAND_SOCKET`, an ambiguous
  output and a missing output. Never switch to a different output.
- Check the format, width, height and stride before allocation. Read the
  shared buffer only after the compositor reports a complete copy.
- Treat each frame as private. It can include the cursor and all visible
  windows. The example prints only counts and dimensions on success.
  Keep frames out of logs, files and error messages.
- A pause invalidates a lease. It cannot revoke a frame that the caller
  already owns. The caller must clear retained frames on stop and check
  the lease under the same lock before publication.

See the [capture decision and checks](../../architecture/desktop-capture.md).
