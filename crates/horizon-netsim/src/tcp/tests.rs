use super::*;
use crate::profile::{GapSchedule, NetworkProfile, ProfileName};

const MS: u64 = NS_PER_MS;

/// A link with this one-way delay and nothing else.
fn quiet(delay_ms: u64) -> NetworkProfile {
    NetworkProfile {
        delay_ms,
        ..ProfileName::Clean.profile()
    }
}

/// Drives one sender on virtual time.
struct Bench {
    sender: Sender,
    link: Conditions,
}

impl Bench {
    fn build(profile: NetworkProfile, seed: u64, open: fn(Conditions, Direction, u64, u64) -> Sender) -> Self {
        let link = Conditions {
            profile,
            gap: profile.gap,
            frozen: false,
            losses: true,
        };
        Self {
            sender: open(link, Direction::Down, seed, 0),
            link,
        }
    }

    fn new(profile: NetworkProfile) -> Self {
        Self::build(profile, 1, Sender::new)
    }

    fn freeze(&mut self, at_ms: u64, frozen: bool) {
        self.link.frozen = frozen;
        self.sender.change(at_ms * MS, self.link);
    }

    fn lose(&mut self, at_ms: u64, losses: bool) {
        self.link.losses = losses;
        self.sender.change(at_ms * MS, self.link);
    }

    fn push(&mut self, at_ms: u64, bytes: &[u8]) {
        self.sender.push(at_ms * MS, Payload::Data(bytes.to_vec()));
    }

    /// Runs until nothing is on its way and returns all that arrived.
    fn arrivals(&mut self) -> Vec<Parcel> {
        let mut seen = Vec::new();
        let mut now_ns = 0;
        loop {
            while let Some(parcel) = self.sender.receive(now_ns) {
                seen.push(parcel);
            }
            let Some(at_ns) = self.sender.next_event_ns() else {
                return seen;
            };
            now_ns = at_ns;
        }
    }

    /// Returns the first byte and the time in milliseconds of each data segment.
    fn first_bytes(&mut self) -> Vec<(u64, u8)> {
        self.arrivals()
            .iter()
            .filter_map(|parcel| match &parcel.payload {
                Payload::Data(bytes) => Some((parcel.decision.depart_ns / MS, bytes[0])),
                _ => None,
            })
            .collect()
    }

    /// Sends `total` bytes at `at_ms` and returns the milliseconds until the last one arrives.
    fn transfer(&mut self, at_ms: u64, total: usize) -> u64 {
        self.push(at_ms, &vec![7; total]);
        let last = self.arrivals().pop().expect("the data arrives");
        last.decision.depart_ns / MS - at_ms
    }
}

#[test]
fn a_new_connection_needs_the_round_trips_of_slow_start() {
    for (bytes, round_trips) in [(10_000, 0), (60_000, 2), (250_000, 4), (1_000_000, 6)] {
        let last_ms = Bench::new(quiet(150)).transfer(0, bytes);
        assert_eq!(last_ms, 150 + round_trips * 300, "{bytes} bytes");
    }
}

#[test]
fn an_idle_connection_starts_again_with_a_small_window() {
    let mut bench = Bench::new(quiet(150));
    assert_eq!(bench.transfer(0, 1_000_000), 1_950);
    assert_eq!(bench.transfer(2_200, 60_000), 150);
    assert_eq!(bench.transfer(9_000, 60_000), 750);
}

#[test]
fn a_rate_limit_spaces_the_segments_of_a_message() {
    let weak_cell = NetworkProfile {
        jitter_ms: 0,
        loss_permille: 0,
        ..ProfileName::WeakCell.profile()
    };
    // 12 packets with 17,176 bytes take 687 ms at 200 kbit/s, then the delay of 200 ms.
    let last_ms = Bench::new(weak_cell).transfer(0, 16 * 1_024);
    assert!((880..=890).contains(&last_ms), "{last_ms} ms");
}

/// The standard square root rule: 1.22 segments for each round trip and square root of the loss.
#[test]
fn random_loss_limits_the_rate_as_in_the_square_root_rule() {
    const TOTAL: usize = 30_000_000;
    const RUNS: u64 = 4;
    for (loss_permille, bytes_per_second) in [(5, 83_300), (10, 58_900), (20, 41_600)] {
        let profile = NetworkProfile {
            loss_permille,
            ..quiet(150)
        };
        let run = |seed| Bench::build(profile, seed, Sender::new).transfer(0, TOTAL);
        let measured = TOTAL as u64 * RUNS * 1_000 / (0..RUNS).map(run).sum::<u64>();
        println!("loss {loss_permille} permille: {measured} B/s, rule {bytes_per_second} B/s");
        assert!(measured.abs_diff(bytes_per_second) * 100 <= bytes_per_second * 20);
    }
}

#[test]
fn a_lost_segment_with_followers_costs_one_round_trip() {
    let mut bench = Bench::new(NetworkProfile {
        loss_permille: 1_000,
        ..quiet(100)
    });
    bench.lose(0, false);
    bench.push(0, b"a");
    bench.lose(10, true);
    bench.push(10, b"b");
    bench.lose(20, false);
    for (at_ms, byte) in [(20, b"c"), (30, b"d"), (40, b"e")] {
        bench.push(at_ms, byte);
    }
    // The answer to the third follower leaves the receiver at 140 ms and is the proof.
    let arrivals = bench.first_bytes();
    assert_eq!(
        arrivals,
        [(100, b'a'), (340, b'b'), (340, b'c'), (340, b'd'), (340, b'e')]
    );
}

#[test]
fn a_lost_segment_without_followers_waits_for_the_timer_that_doubles() {
    let mut bench = Bench::new(NetworkProfile {
        loss_permille: 1_000,
        ..quiet(100)
    });
    bench.push(0, b"a");
    // The sender tries at 0, 400, 1200 and 2800 ms.
    bench.lose(1_300, false);
    let arrivals = bench.arrivals();
    assert_eq!(arrivals.len(), 1);
    assert_eq!(arrivals[0].decision.depart_ns, 2_900 * MS);
    assert!(arrivals[0].decision.stalled);
}

#[test]
fn data_waits_after_an_outage_for_the_next_retry() {
    let mut bench = Bench::new(quiet(100));
    bench.freeze(500, true);
    bench.push(600, b"a");
    bench.freeze(3_000, false);
    // The sender tries at 600, 1000, 1800 and 3400 ms.
    assert_eq!(bench.first_bytes(), [(3_500, b'a')]);
}

#[test]
fn an_outage_takes_the_data_that_is_on_its_way() {
    let mut bench = Bench::new(quiet(100));
    bench.push(0, b"a");
    bench.freeze(50, true);
    bench.freeze(60, false);
    assert_eq!(bench.first_bytes(), [(500, b'a')]);
}

#[test]
fn data_arrives_one_time_when_an_outage_takes_the_acknowledgement() {
    let mut bench = Bench::new(quiet(100));
    bench.push(0, b"a");
    bench.freeze(150, true);
    bench.freeze(250, false);
    bench.push(260, b"b");
    assert_eq!(bench.first_bytes(), [(100, b'a'), (360, b'b')]);
}

#[test]
fn a_planned_gap_names_itself_in_the_data_that_it_held() {
    let mut bench = Bench::new(NetworkProfile {
        gap: Some(GapSchedule::new(10_000, 500)),
        ..quiet(100)
    });
    // The gap is from 10,000 to 10,500 ms. The sender tries at 9950, 10,350 and 11,150 ms.
    bench.push(9_950, b"a");
    bench.push(9_960, b"b");
    let arrivals = bench.arrivals();
    let window = GapWindow {
        start_ns: 10_000 * MS,
        end_ns: 10_500 * MS,
    };
    assert_eq!(arrivals.len(), 2);
    assert_eq!(arrivals[0].decision.depart_ns, 11_250 * MS);
    assert!(arrivals.iter().all(|parcel| parcel.decision.gap_window == Some(window)));
    assert!(arrivals[0].decision.entered_new_gap);
    assert!(!arrivals[1].decision.entered_new_gap);
}

#[test]
fn the_receiver_gets_each_byte_in_order_and_then_the_end() {
    let sent: Vec<u8> = (0..=250).cycle().take(200_000).collect();
    let mut bench = Bench::new(ProfileName::Train.profile());
    for piece in sent.chunks(3_000) {
        bench.push(0, piece);
    }
    bench.sender.push(0, Payload::End(Shutdown::Write));
    assert!(bench.sender.holds_end());

    let mut arrivals = bench.arrivals();
    assert!(arrivals.is_sorted_by_key(|parcel| parcel.decision.depart_ns));
    assert!(arrivals.iter().any(|parcel| parcel.decision.stalled));
    let end = arrivals.pop().expect("the end arrives");
    assert_eq!(end.payload, Payload::End(Shutdown::Write));
    let received: Vec<u8> = arrivals
        .into_iter()
        .flat_map(|parcel| match parcel.payload {
            Payload::Data(bytes) => bytes,
            other => panic!("{other:?} before the end"),
        })
        .collect();
    assert_eq!(received, sent);
    assert!(!bench.sender.holds_end());
}

#[test]
fn a_connection_setup_takes_one_round_trip_before_the_data() {
    let mut bench = Bench::build(quiet(100), 1, Sender::connect);
    bench.push(0, b"a");
    let arrivals = bench.arrivals();
    assert_eq!(arrivals[0].payload, Payload::Open);
    assert_eq!(arrivals[0].decision.depart_ns, 300 * MS);
    assert_eq!(arrivals[1].decision.depart_ns, 300 * MS);
    assert!(!bench.sender.was_cut_in_setup());
}

#[test]
fn a_connection_setup_in_an_outage_tries_again_after_one_second() {
    let mut bench = Bench::build(quiet(100), 1, Sender::connect);
    bench.freeze(50, true);
    assert!(bench.sender.was_cut_in_setup());
    bench.push(60, b"a");
    bench.freeze(1_500, false);
    // The setup starts at 0, 1000 and 2000 ms.
    assert_eq!(bench.first_bytes(), [(2_300, b'a')]);
}

#[test]
fn the_seed_decides_the_arrivals() {
    let run = |seed| {
        let mut bench = Bench::build(ProfileName::LossyMobile.profile(), seed, Sender::new);
        bench.push(0, &vec![7; 100_000]);
        bench.first_bytes()
    };
    assert_eq!(run(1), run(1));
    assert_ne!(run(1), run(2));
}
