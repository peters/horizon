//! One capture serves all viewers. A viewer can start only with a complete picture, and the
//! adapter gives one after each pause. Thus a new viewer needs a short restart of the capture.
use crate::protocol::Command;

/// The bridge refuses 128 pauses that wait. A viewer that starts and stops must not get there.
const MAX_BARRIERS: usize = 8;

/// What the viewers need together. A rate of zero means that no viewer asks for pictures.
#[derive(Clone, Copy, Default)]
pub(super) struct Wish {
    pub rate: u32,
    pub jpeg: bool,
    pub restart: bool,
}

pub(super) struct Source {
    rate: u32,
    jpeg: bool,
    /// Pauses that the adapter did not confirm. A picture before the last one is obsolete.
    barriers: usize,
    /// The next picture is complete: it does not depend on an earlier picture.
    fresh: bool,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            rate: 0,
            jpeg: false,
            barriers: 0,
            fresh: true,
        }
    }
}

impl Source {
    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn settled(&self) -> bool {
        self.barriers == 0
    }

    pub fn fresh(&self) -> bool {
        self.fresh
    }

    pub fn delivered(&mut self) {
        self.fresh = false;
    }

    /// `false` for a confirmation without a pause.
    pub fn paused(&mut self) -> bool {
        let waits = self.barriers > 0;
        self.barriers -= usize::from(waits);
        waits
    }

    /// The commands that bring the adapter to `wish`. The adapter changes its format only in a pause.
    pub fn follow(&mut self, wish: Wish) -> Vec<(Command, String)> {
        let mut commands = Vec::new();
        if self.barriers >= MAX_BARRIERS {
            return commands;
        }
        if self.rate != 0 && (wish.rate == 0 || wish.jpeg != self.jpeg || (wish.restart && !self.fresh)) {
            let line = format!("rate 0\n{}", self.select(wish.jpeg));
            commands.push((Command::Rate(0), line));
            self.rate = 0;
            self.barriers += 1;
            self.fresh = true;
        }
        if self.rate != wish.rate {
            let line = format!("{}rate {}\n", self.select(wish.jpeg), wish.rate);
            commands.push((Command::Rate(wish.rate), line));
            self.rate = wish.rate;
        }
        commands
    }

    fn select(&mut self, jpeg: bool) -> &'static str {
        if std::mem::replace(&mut self.jpeg, jpeg) == jpeg {
            ""
        } else if jpeg {
            "format jpeg\n"
        } else {
            "format video\n"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(source: &mut Source, rate: u32, jpeg: bool, restart: bool) -> String {
        let commands = source.follow(Wish { rate, jpeg, restart });
        commands.into_iter().map(|(_, line)| line).collect()
    }

    #[test]
    fn a_new_viewer_restarts_the_capture_once_and_a_rate_change_does_not() {
        let mut source = Source::default();
        assert_eq!(
            lines(&mut source, 30, false, true),
            "rate 30\n",
            "the first picture is complete"
        );
        source.delivered();
        assert_eq!(lines(&mut source, 20, false, false), "rate 20\n");
        assert!(source.settled());
        assert_eq!(lines(&mut source, 20, false, true), "rate 0\nrate 20\n");
        assert!(!source.settled());
        assert_eq!(
            lines(&mut source, 20, false, true),
            "",
            "one restart serves all that wait"
        );
        assert!(source.paused());
        assert!(!source.paused());
        assert!(source.fresh());
        assert_eq!(lines(&mut source, 0, false, false), "rate 0\n");
    }

    #[test]
    fn the_format_changes_only_in_a_pause() {
        let mut source = Source::default();
        assert_eq!(lines(&mut source, 30, true, false), "format jpeg\nrate 30\n");
        assert_eq!(lines(&mut source, 30, false, false), "rate 0\nformat video\nrate 30\n");
        assert_eq!(lines(&mut source, 0, true, false), "rate 0\nformat jpeg\n");
        assert_eq!(lines(&mut source, 0, false, false), "");
        assert_eq!(lines(&mut source, 10, false, false), "format video\nrate 10\n");
    }

    #[test]
    fn a_viewer_that_starts_and_stops_cannot_collect_pauses_without_end() {
        let mut source = Source::default();
        for _ in 0..200 {
            source.follow(Wish {
                rate: 30,
                ..Wish::default()
            });
            source.follow(Wish::default());
        }
        assert_eq!(source.barriers, MAX_BARRIERS);
        assert!(source.paused());
        source.follow(Wish::default());
        assert_eq!(source.rate(), 0, "the last wish wins when there is room again");
    }
}
