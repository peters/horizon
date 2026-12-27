# Recordings of a clear

These files hold the bytes that Claude Code 2.1.358 wrote to a terminal in a test rig. The number in each name is the
width of the terminal at the first clear. The conversations are synthetic. They hold no host name, no private path and
no key.

- The terminal has 30 rows. In `sizes-113.pty` and `message-120.pty` it gets new sizes, and the list `SIZED` in
  `../recordings.rs` has the place of each one.
- The title `HORIZON_CLEAR:test` is the marker of a clear. In the two files with new sizes, the hook of Horizon printed
  it, and `test` stands in place of the launch owner. In the other files, a hook of the rig printed it.
- The hook of the rig also printed a marker when the program ended. Horizon does not do that, so these files end before
  that marker.
- A fixed number of the same length stands in place of the random number of a session. In `sizes-113.pty`,
  `/work/test/project1` stands in place of the folder of the rig. No other byte has changed.
