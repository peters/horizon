//! Exercise two watches of one authorized output. Only metadata leaves the capture thread.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
fn main() -> Result<(), &'static str> {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::{Duration, Instant};

    use horizon_desktop::{CaptureLease, Stream};

    struct Sample {
        width: u32,
        height: u32,
        lease: CaptureLease,
    }

    let mut args = std::env::args_os().skip(1);
    let Some(output) = args.next().and_then(|name| name.into_string().ok()) else {
        return Err("Usage: capture OUTPUT");
    };
    if output.trim().is_empty() || args.next().is_some() {
        return Err("Usage: capture OUTPUT");
    }

    let (frames, events) = channel();
    let errors = frames.clone();
    let stream = Stream::wayland(
        output,
        move |frame, lease| {
            let _ = frames.send(Ok(Sample {
                width: frame.width,
                height: frame.height,
                lease,
            }));
        },
        move |_| {
            let _ = errors.send(Err("Wayland capture failed"));
        },
    )
    .map_err(|_| "Cannot start the capture worker")?;

    let mut counts = [0_u32; 2];
    let mut dimensions = (0, 0);
    for count in &mut counts {
        stream.set_rate(30);
        let mut deadline = Instant::now() + Duration::from_secs(7);
        let mut watch = None;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            let sample = match events.recv_timeout(remaining) {
                Ok(result) => result?,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return Err("Capture worker stopped"),
            };
            if !sample.lease.is_current() {
                continue;
            }
            if watch.is_none() {
                deadline = Instant::now() + Duration::from_secs(1);
                watch = Some(sample.lease);
            }
            *count += 1;
            dimensions = (sample.width, sample.height);
        }
        let watch = watch.ok_or("No first frame")?;
        if !watch.is_current() {
            return Err("Capture stopped before pause");
        }
        stream.set_rate(0);
        if watch.is_current() {
            return Err("Pause did not invalidate the watch");
        }
    }
    let [first, resumed] = counts;
    let (width, height) = dimensions;
    println!("frames={first} resumed_frames={resumed} width={width} height={height}");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("This example requires Linux with a compatible Wayland compositor.");
    std::process::ExitCode::FAILURE
}
