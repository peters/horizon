//! Opt-in wall-clock timings for the local desktop launcher and the headless
//! home. Only the writer thread touches the profile file. A full queue drops
//! samples instead of delaying input, rendering or a home pass.
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use horizon_core::PanelKind;

struct Profile {
    start: Instant,
    send: SyncSender<(Duration, Sample)>,
    dropped: AtomicU64,
}

static PROFILE: OnceLock<Profile> = OnceLock::new();
const WINDOW: Duration = Duration::from_secs(5);
const SLOW: Duration = Duration::from_micros(16_667);
const HOME_PHASE_COUNT: usize = 6;
/// A `some avg10` pressure share from which the host is reported without a slow sample.
const HOST_PRESSURE_PERCENT: f32 = 10.0;
thread_local! {
    static MENU: Cell<(&'static str, Duration)> = const { Cell::new(("closed", Duration::ZERO)) };
    static PHASES: Cell<[Duration; 4]> = const { Cell::new([Duration::ZERO; 4]) };
}

enum Sample {
    Finish(SyncSender<()>),
    Startup(&'static str, Duration),
    Operation(&'static str, Duration),
    Panel(PanelKind, Duration, Duration, bool),
    Frame(&'static str, Duration, Duration, [Duration; 4], usize),
    HomeTick(Duration, [Duration; HOME_PHASE_COUNT], usize),
}

pub(crate) fn start(started: Instant, home: &Path, requested: bool, file_path: Option<PathBuf>) {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(started.elapsed());
    let pid = std::process::id();
    // A launcher may collect its own timings before it execs this process.
    // Its child shells inherit the environment but have a different PID.
    let launcher_path = std::env::var("HORIZON_UI_PROFILE_PID")
        .ok()
        .filter(|owner| owner.parse::<u32>().ok() == Some(pid))
        .and_then(|_| std::env::var_os("HORIZON_UI_PROFILE"))
        .map(PathBuf::from);
    let dir = home.join("diagnostics/ui");
    if !requested && file_path.is_none() && launcher_path.is_none() && !dir.join("enabled").is_file() {
        return;
    }
    let (send, recv) = mpsc::sync_channel(1024);
    if let Err(error) = std::thread::Builder::new().name("ui-profile".into()).spawn(move || {
        let mut options = OpenOptions::new();
        options.mode(0o600).write(true);
        let file = if let Some(path) = file_path {
            options.create_new(true).open(path)
        } else if let Some(path) = launcher_path {
            options.create(true).append(true).open(path)
        } else {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .and_then(|()| {
                    options
                        .create_new(true)
                        .open(dir.join(format!("run-{}-{pid}.log", epoch.as_millis())))
                })
        };
        let result = file.and_then(|mut file| {
            writeln!(file, "process_epoch_ms={} pid={pid}", epoch.as_millis())?;
            write_samples(&mut file, &recv)
        });
        if let Err(error) = result {
            eprintln!("Horizon desktop profiling failed: {error}");
        }
    }) {
        eprintln!("Horizon desktop profiling failed: {error}");
        return;
    }
    let _ = PROFILE.set(Profile {
        start: started,
        send,
        dropped: AtomicU64::new(0),
    });
}

// The window has already closed, or this invocation just woke another window.
// Give the writer a bounded opportunity to flush the last partial window.
pub(crate) fn finish() {
    if let Some(profile) = PROFILE.get() {
        let (done, ack) = mpsc::sync_channel(1);
        if profile
            .send
            .try_send((profile.start.elapsed(), Sample::Finish(done)))
            .is_ok()
        {
            let _ = ack.recv_timeout(Duration::from_millis(150));
        }
    }
}

fn record(sample: Sample) {
    if let Some(profile) = PROFILE.get()
        && profile.send.try_send((profile.start.elapsed(), sample)).is_err()
    {
        profile.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn checkpoint(previous: &mut Instant, name: &'static str) {
    let now = Instant::now();
    record(Sample::Startup(name, now.duration_since(*previous)));
    *previous = now;
}

pub(crate) fn panel(kind: PanelKind, place: Duration, create: Duration, ok: bool) {
    record(Sample::Panel(kind, place, create, ok));
}

/// Time from the first dispatched input to completion of the next redraw
/// for the same window. Ignore input abandoned by an occluded or closed window.
#[derive(Default)]
pub(crate) struct InputLatency {
    pending: HashMap<winit::window::WindowId, (&'static str, Instant)>,
}

impl InputLatency {
    pub(crate) fn observe(
        &mut self,
        window: winit::window::WindowId,
        event: &winit::event::WindowEvent,
    ) -> Option<Operation> {
        use winit::event::WindowEvent;
        PROFILE.get()?;
        let kind = match event {
            WindowEvent::RedrawRequested => return self.pending.remove(&window).map(|(name, at)| Operation(name, at)),
            WindowEvent::Occluded(true) | WindowEvent::Focused(false) | WindowEvent::Destroyed => {
                self.pending.remove(&window);
                return None;
            }
            WindowEvent::KeyboardInput { .. } => "key_to_redraw",
            WindowEvent::MouseWheel { .. } | WindowEvent::PinchGesture { .. } => "scroll_to_redraw",
            WindowEvent::CursorMoved { .. } | WindowEvent::MouseInput { .. } => "pointer_to_redraw",
            _ => return None,
        };
        self.pending.entry(window).or_insert_with(|| (kind, Instant::now()));
        None
    }
}

pub(crate) struct Operation(&'static str, Instant);

pub(crate) fn operation(name: &'static str) -> Option<Operation> {
    PROFILE.get().map(|_| Operation(name, Instant::now()))
}

pub(crate) fn window_operation(event: &winit::event::WindowEvent) -> Option<Operation> {
    use winit::event::WindowEvent;
    operation(match event {
        WindowEvent::RedrawRequested => "native_redraw",
        WindowEvent::MouseWheel { .. } | WindowEvent::PinchGesture { .. } => "native_scroll",
        WindowEvent::KeyboardInput { .. } => "native_key",
        WindowEvent::CursorMoved { .. } | WindowEvent::MouseInput { .. } => "native_pointer",
        _ => "native_window_event",
    })
}

impl Drop for Operation {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed();
        if elapsed >= SLOW {
            record(Sample::Operation(self.0, elapsed));
        }
    }
}

pub(crate) struct Menu(&'static str, Instant);

pub(crate) fn menu(name: &'static str) -> Option<Menu> {
    PROFILE.get().map(|_| Menu(name, Instant::now()))
}

impl Drop for Menu {
    fn drop(&mut self) {
        MENU.set((self.0, MENU.get().1 + self.1.elapsed()));
    }
}

pub(crate) fn phases(times: [Duration; 4]) {
    if PROFILE.get().is_some() {
        PHASES.set(times);
    }
}

pub(crate) fn begin_ui() -> Option<Instant> {
    PROFILE.get().map(|_| {
        MENU.set(("closed", Duration::ZERO));
        PHASES.set([Duration::ZERO; 4]);
        Instant::now()
    })
}

pub(crate) fn finish_ui(start: Option<Instant>, panels: usize) {
    if let Some(start) = start {
        let (menu, draw) = MENU.get();
        record(Sample::Frame(menu, start.elapsed(), draw, PHASES.get(), panels));
    }
}

/// The parts of one headless home pass, in the order in which the pass runs them.
#[derive(Clone, Copy)]
pub(crate) enum HomePhase {
    Prepare,
    Output,
    Host,
    Sync,
    Panels,
    Persist,
}

/// Wall-clock time of one headless home pass. It does nothing without a capture.
pub(crate) struct HomeTick(Option<(Instant, Instant, [Duration; HOME_PHASE_COUNT])>);

pub(crate) fn home_tick() -> HomeTick {
    HomeTick(PROFILE.get().map(|_| {
        let now = Instant::now();
        (now, now, [Duration::ZERO; HOME_PHASE_COUNT])
    }))
}

impl HomeTick {
    /// Gives the time since the last call, or since the start, to `phase`.
    pub(crate) fn lap(&mut self, phase: HomePhase) {
        if let Some((_, last, phases)) = &mut self.0 {
            let now = Instant::now();
            phases[phase as usize] += now.duration_since(*last);
            *last = now;
        }
    }

    pub(crate) fn finish(self, panels: usize) {
        if let Some((start, last, phases)) = self.0 {
            record(Sample::HomeTick(last.duration_since(start), phases, panels));
        }
    }
}

/// Load and `some avg10` pressure of a Linux host, and whether a pressure share
/// is high. Other systems, and a container without pressure files, give less.
fn host_line(read: impl Fn(&str) -> Option<String>) -> Option<(bool, String)> {
    let load = read("/proc/loadavg")?;
    let mut line = format!("load1={}", load.split_whitespace().next()?);
    let mut pressed = false;
    for resource in ["cpu", "memory", "io"] {
        let Some(text) = read(&format!("/proc/pressure/{resource}")) else {
            continue;
        };
        let Some(share) = text
            .lines()
            .find_map(|row| row.strip_prefix("some "))
            .and_then(|row| row.split_whitespace().find_map(|field| field.strip_prefix("avg10=")))
        else {
            continue;
        };
        pressed |= share.parse::<f32>().is_ok_and(|share| share >= HOST_PRESSURE_PERCENT);
        let _ = write!(line, " {resource}_some_avg10={share}");
    }
    Some((pressed, line))
}

#[derive(Default)]
struct Frames {
    count: u64,
    slow: u64,
    over_240hz_budget: u64,
    over_120hz_budget: u64,
    total: Duration,
    max: Duration,
    menu: Duration,
    menu_max: Duration,
}

/// Writes the summaries of one window and empties its counters.
fn write_window(
    out: &mut impl Write,
    groups: &mut BTreeMap<&str, Frames>,
    ticks: &mut Frames,
    slow_seen: bool,
    last: Duration,
) -> io::Result<()> {
    let ticks = std::mem::take(ticks);
    if ticks.slow > 0 {
        writeln!(
            out,
            "app_ms={} home_ticks n={} avg_us={} max_us={} over_16ms={}",
            last.as_millis(),
            ticks.count,
            ticks.total.as_micros() / u128::from(ticks.count),
            ticks.max.as_micros(),
            ticks.slow
        )?;
    }
    let slow = slow_seen || ticks.slow > 0;
    if let Some((pressed, host)) = host_line(|path| std::fs::read_to_string(path).ok())
        && (slow || pressed)
    {
        let now = PROFILE.get().map_or(last, |profile| profile.start.elapsed());
        writeln!(out, "app_ms={} host {host}", now.as_millis())?;
    }
    for (menu, g) in std::mem::take(groups) {
        writeln!(
            out,
            "app_ms={} frames menu={menu} n={} avg_us={} max_us={} over_16ms={} menu_avg_us={} menu_max_us={} over_4_17ms={} over_8_33ms={}",
            last.as_millis(),
            g.count,
            g.total.as_micros() / u128::from(g.count),
            g.max.as_micros(),
            g.slow,
            g.menu.as_micros() / u128::from(g.count),
            g.menu_max.as_micros(),
            g.over_240hz_budget,
            g.over_120hz_budget
        )?;
    }
    if let Some(p) = PROFILE.get() {
        let dropped = p.dropped.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            writeln!(out, "dropped_samples={dropped}")?;
        }
    }
    Ok(())
}

fn write_home_tick(
    out: &mut impl Write,
    ticks: &mut Frames,
    first: bool,
    at: Duration,
    (duration, phases, panels): (Duration, [Duration; HOME_PHASE_COUNT], usize),
) -> io::Result<()> {
    let [prepare, output, host, sync, panel_work, persist] = phases;
    ticks.count += 1;
    ticks.total += duration;
    let new_max = duration > ticks.max;
    ticks.max = ticks.max.max(duration);
    ticks.slow += u64::from(duration >= SLOW);
    if first || (duration >= SLOW && (ticks.slow <= 5 || new_max)) {
        let tag = if first { "first_home_tick" } else { "slow_home_tick" };
        writeln!(
            out,
            "app_ms={} {tag} elapsed_us={} prepare_us={} output_us={} host_us={} sync_us={} panels_us={} persist_us={} panels={panels}",
            at.as_millis(),
            duration.as_micros(),
            prepare.as_micros(),
            output.as_micros(),
            host.as_micros(),
            sync.as_micros(),
            panel_work.as_micros(),
            persist.as_micros()
        )?;
    }
    Ok(())
}

fn write_samples(out: &mut impl Write, recv: &Receiver<(Duration, Sample)>) -> io::Result<()> {
    let mut groups = BTreeMap::<&str, Frames>::new();
    let mut operations = BTreeMap::<&str, (usize, Duration)>::new();
    let mut ticks = Frames::default();
    let mut slow_seen = false;
    let mut deadline = Instant::now() + WINDOW;
    let mut first = true;
    let mut last = Duration::ZERO;
    loop {
        let sample = recv.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        let finished = matches!(sample, Err(RecvTimeoutError::Disconnected));
        let mut done = None;
        if let Ok((at, sample)) = sample {
            last = at;
            let t = at.as_millis();
            match sample {
                Sample::Finish(sender) => done = Some(sender),
                Sample::Startup(name, span) => {
                    writeln!(out, "app_ms={t} startup={name} elapsed_us={}", span.as_micros())?;
                }
                Sample::Operation(name, duration) => {
                    let (count, max) = operations.entry(name).or_default();
                    slow_seen = true;
                    if *count < 5 || duration > *max {
                        writeln!(out, "app_ms={t} operation={name} elapsed_us={}", duration.as_micros())?;
                    }
                    *max = (*max).max(duration);
                    *count += 1;
                }
                Sample::Panel(kind, place, create, ok) => writeln!(
                    out,
                    "app_ms={t} panel={kind:?} place_us={} board_create_us={} ok={ok}",
                    place.as_micros(),
                    create.as_micros()
                )?,
                Sample::Frame(menu, duration, draw, [inputs, transitions, render, finalize], panels) => {
                    let g = groups.entry(menu).or_default();
                    g.count += 1;
                    g.over_240hz_budget += u64::from(duration >= Duration::from_micros(4_167));
                    g.over_120hz_budget += u64::from(duration >= Duration::from_micros(8_333));
                    g.total += duration;
                    g.menu += draw;
                    let new_max = duration > g.max;
                    g.max = g.max.max(duration);
                    g.menu_max = g.menu_max.max(draw);
                    if duration >= SLOW {
                        g.slow += 1;
                        slow_seen = true;
                    }
                    if first || (duration >= SLOW && (g.slow <= 5 || new_max)) {
                        let tag = if first { "first_ui" } else { "slow_ui" };
                        writeln!(
                            out,
                            "app_ms={t} {tag} menu={menu} ui_us={} menu_us={} inputs_us={} transitions_us={} render_us={} finalize_us={} panels={panels}",
                            duration.as_micros(),
                            draw.as_micros(),
                            inputs.as_micros(),
                            transitions.as_micros(),
                            render.as_micros(),
                            finalize.as_micros()
                        )?;
                    }
                    first = false;
                }
                Sample::HomeTick(duration, phases, panels) => {
                    write_home_tick(out, &mut ticks, first, at, (duration, phases, panels))?;
                    first = false;
                }
            }
        }
        if finished || done.is_some() || Instant::now() >= deadline {
            operations.clear();
            write_window(out, &mut groups, &mut ticks, std::mem::take(&mut slow_seen), last)?;
            if let Some(done) = done {
                out.flush()?;
                let _ = done.try_send(());
                return Ok(());
            }
            if finished {
                return Ok(());
            }
            deadline = Instant::now() + WINDOW;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_capture_keeps_the_last_window_and_separates_open_menu_passes() {
        let (tx, rx) = mpsc::sync_channel(3);
        for (menu, millis) in [("closed", 3), ("panel", 20), ("panel", 4)] {
            let duration = Duration::from_millis(millis);
            let menu_time = if menu == "closed" {
                Duration::ZERO
            } else {
                Duration::from_millis(1)
            };
            tx.send((
                duration,
                Sample::Frame(menu, duration, menu_time, [Duration::ZERO; 4], 2),
            ))
            .expect("send a pass");
        }
        drop(tx);
        let mut output = Vec::new();
        write_samples(&mut output, &rx).expect("finish the writer");
        let output = String::from_utf8(output).expect("plain text");
        assert!(output.contains("first_ui menu=closed"));
        assert!(output.contains("slow_ui menu=panel"));
        assert!(output.contains("frames menu=closed n=1 avg_us=3000"));
        assert!(output.contains("frames menu=panel n=2 avg_us=12000 max_us=20000 over_16ms=1 menu_avg_us=1000"));
    }

    #[test]
    fn a_home_capture_reports_a_slow_pass_by_phase() {
        let (tx, rx) = mpsc::sync_channel(2);
        for (millis, sync) in [(2, 0), (40, 30)] {
            let mut phases = [Duration::ZERO; HOME_PHASE_COUNT];
            phases[HomePhase::Sync as usize] = Duration::from_millis(sync);
            let duration = Duration::from_millis(millis);
            tx.send((duration, Sample::HomeTick(duration, phases, 3)))
                .expect("send a pass");
        }
        drop(tx);
        let mut output = Vec::new();
        write_samples(&mut output, &rx).expect("finish the writer");
        let output = String::from_utf8(output).expect("plain text");
        assert!(output.contains("app_ms=2 first_home_tick elapsed_us=2000 "));
        assert!(output.contains(
            "app_ms=40 slow_home_tick elapsed_us=40000 prepare_us=0 output_us=0 host_us=0 sync_us=30000 panels_us=0 persist_us=0 panels=3"
        ));
        assert!(output.contains("app_ms=40 home_ticks n=2 avg_us=21000 max_us=40000 over_16ms=1"));
    }

    #[test]
    fn a_quiet_home_window_writes_no_summary() {
        let (tx, rx) = mpsc::sync_channel(1);
        let duration = Duration::from_millis(2);
        tx.send((
            duration,
            Sample::HomeTick(duration, [Duration::ZERO; HOME_PHASE_COUNT], 1),
        ))
        .expect("send a pass");
        drop(tx);
        let mut output = Vec::new();
        write_samples(&mut output, &rx).expect("finish the writer");
        let output = String::from_utf8(output).expect("plain text");
        assert!(output.contains("first_home_tick") && !output.contains("home_ticks"));
    }

    #[test]
    fn the_host_line_reports_load_and_the_pressure_files_that_exist() {
        let files = |cpu: &'static str| {
            move |path: &str| match path {
                "/proc/loadavg" => Some("2.25 2.33 2.28 3/1885 918422\n".to_string()),
                "/proc/pressure/cpu" => Some(format!(
                    "some avg10={cpu} avg60=1.23 avg300=1.52 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n"
                )),
                "/proc/pressure/io" => Some("some avg10=0.04 avg60=0.10 avg300=0.15 total=1\n".to_string()),
                _ => None,
            }
        };
        assert_eq!(
            host_line(files("12.50")),
            Some((true, "load1=2.25 cpu_some_avg10=12.50 io_some_avg10=0.04".to_string()))
        );
        assert_eq!(host_line(files("1.45")).map(|(pressed, _)| pressed), Some(false));
        assert_eq!(host_line(|_| None), None);
    }
}
