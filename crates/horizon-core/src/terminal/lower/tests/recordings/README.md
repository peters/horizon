# Recordings of new sizes

These files hold the bytes that Claude Code 2.1.358 wrote to a terminal in a test rig. The number in each name is the
width of the terminal at the start. The test `recordings.rs` has the list of the sizes, with the byte at which each size
starts. The program got each new size after it had drawn its rows for the size before.

`drag-120.pty` is a drag of the lower edge of a panel, one row at a time. There the terminal got each new size at once,
and the program got it 80 ms later, as in a panel.

`fast-drag-113.pty` is a drag of the corner of a panel in Horizon, in a window that drew about ten pictures in one
second. The sizes are those that the program got. The test `wait.rs` has their list.

The conversations are synthetic. They hold no host name, no private path and no key.

The files end before the bytes that the program writes when it ends, because these have the number of the session.
`~/test` stands in place of the folder of the rig. No other byte has changed.
