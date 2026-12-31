use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::frames::{self, Frame};
use crate::stop::{OpenMarkers, OutputMarker};

const MARKER: &[u8] = b"\x1b]2;HORIZON_CLEAR:0f\x07";

#[test]
fn a_program_that_ends_before_the_action_of_its_marker_gets_it_and_loses_no_output() {
    let (mut holder, link) = UnixStream::pair().expect("a socket pair");
    let size = WindowSize {
        num_lines: 24,
        num_cols: 80,
        cell_width: 8,
        cell_height: 16,
    };
    let mut panel = PanelPty::attached(link, size, Duration::ZERO).expect("a panel attaches");
    let open = OpenMarkers::default();
    let actions = Arc::new(AtomicUsize::new(0));
    let stop = OutputStop::new(OutputMarker::new(MARKER).expect("a marker"), open.clone(), {
        let actions = Arc::clone(&actions);
        move || {
            actions.fetch_add(1, Ordering::AcqRel);
        }
    });
    panel.stop_at(stop).expect("a wake");
    let mut last = Vec::new();
    let output = [b"before", MARKER, b"after"].concat();
    frames::write(&mut last, &Frame::Output(output)).expect("a frame in memory");
    frames::write(&mut last, &Frame::Exit(Some(0))).expect("a frame in memory");
    holder.write_all(&last).expect("the panel reads");
    let read = |panel: &mut PanelPty| {
        let mut buffer = [0; 256];
        let got = panel.reader().read(&mut buffer).expect("output");
        buffer[..got].to_vec()
    };

    assert_eq!(read(&mut panel), [b"before", MARKER].concat());
    assert!(open.take(), "the parser takes the marker");
    // The event loop sees the end now, reads one time more and then ends.
    assert!(
        panel.next_child_event().is_some(),
        "the exit frame came with the output"
    );

    assert_eq!(actions.load(Ordering::Acquire), 1);
    assert_eq!(read(&mut panel), b"after");
}
