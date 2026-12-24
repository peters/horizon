#![forbid(unsafe_code)]

//! CLI entry point for `horizon-netsim`.

use std::env;
use std::io;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_netsim::{
    DEFAULT_LISTEN_ADDR, DEFAULT_SEED, Direction, LinkProxy, MODEL_VERSION, NetSimError, ProfileName, ProxyConfig,
    answer_line, format_profile_table,
};

const DEFAULT_STATS_SECS: u64 = 10;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("horizon-netsim: {err}");
            ExitCode::from(2)
        }
    }
}

fn usage() -> &'static str {
    "\
Usage:
  horizon-netsim --listen <addr:port> --target <host:port> --profile <name> [--seed N] [--stats-secs N]
  horizon-netsim profiles
  horizon-netsim profiles --netem <name> [--direction up|down]
  horizon-netsim profiles --shell <name>

Options:
  --listen <addr:port>   Local bind address (default: 127.0.0.1:18787)
  --target <host:port>   Target host:port to forward connections to
  --profile <name>       Profile: clean, mid-haul, long-haul, satellite, lossy-mobile, blackout, train, weak-cell, geo-satellite
  --seed <N>             Deterministic PRNG seed (default: 1)
  --stats-secs <N>       Stats reporting interval in seconds, 0 = on exit only (default: 10)
  -h, --help             Show this help

Commands on standard input, one per line, each with one answer line (ok ... or error ...):
  freeze                 Lose every packet; no connection closes, and a new one waits
  unfreeze               Let packets pass; held bytes follow at the next try of their sender
  strand                 Make the present connections silent for ever; new ones work
  sever                  Close the connections that are not stranded
  stats                  Report the counters and the state of the link
  profile <name>         Use this profile for the packets that leave from now on"
}

fn run(args: &[String]) -> Result<(), NetSimError> {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        println!("{}", usage());
        return Ok(());
    }
    if args[0] == "profiles" {
        return run_profiles(&args[1..]);
    }
    run_proxy(args)
}

fn run_profiles(args: &[String]) -> Result<(), NetSimError> {
    if args.is_empty() {
        print!("{}", format_profile_table());
        return Ok(());
    }
    let mut netem_profile: Option<ProfileName> = None;
    let mut shell_profile: Option<ProfileName> = None;
    let mut direction = Direction::Up;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--netem" => {
                let val = next_value(args, &mut i, "--netem")?;
                netem_profile = Some(val.parse()?);
            }
            "--shell" => {
                let val = next_value(args, &mut i, "--shell")?;
                shell_profile = Some(val.parse()?);
            }
            "--direction" => {
                let val = next_value(args, &mut i, "--direction")?;
                direction = val.parse()?;
            }
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(());
            }
            other => {
                return Err(NetSimError::InvalidArgument(format!(
                    "unknown option for 'profiles': '{other}'"
                )));
            }
        }
        i += 1;
    }

    if let Some(name) = shell_profile {
        print!("{}", name.profile().shell_assignments());
        return Ok(());
    }
    if let Some(name) = netem_profile {
        println!("{}", name.profile().tc_netem_args(direction));
        return Ok(());
    }
    print!("{}", format_profile_table());
    Ok(())
}

fn run_proxy(args: &[String]) -> Result<(), NetSimError> {
    let mut listen_addr = DEFAULT_LISTEN_ADDR.to_owned();
    let mut target_addr: Option<String> = None;
    let mut profile_name: Option<ProfileName> = None;
    let mut seed = DEFAULT_SEED;
    let mut stats_secs = DEFAULT_STATS_SECS;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--listen" => {
                next_value(args, &mut i, "--listen")?.clone_into(&mut listen_addr);
            }
            "--target" => {
                target_addr = Some(next_value(args, &mut i, "--target")?.to_owned());
            }
            "--profile" => {
                let val = next_value(args, &mut i, "--profile")?;
                profile_name = Some(val.parse()?);
            }
            "--seed" => {
                let val = next_value(args, &mut i, "--seed")?;
                seed = val
                    .parse()
                    .map_err(|_| NetSimError::InvalidArgument(format!("invalid --seed value '{val}'")))?;
            }
            "--stats-secs" => {
                let val = next_value(args, &mut i, "--stats-secs")?;
                stats_secs = val
                    .parse()
                    .map_err(|_| NetSimError::InvalidArgument(format!("invalid --stats-secs value '{val}'")))?;
            }
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(());
            }
            other => {
                return Err(NetSimError::InvalidArgument(format!("unknown option '{other}'")));
            }
        }
        i += 1;
    }

    let target_addr =
        target_addr.ok_or_else(|| NetSimError::InvalidArgument("missing required --target".to_owned()))?;
    let profile_name =
        profile_name.ok_or_else(|| NetSimError::InvalidArgument("missing required --profile".to_owned()))?;

    let profile = profile_name.profile();
    let config = ProxyConfig {
        listen_addr,
        target_addr: target_addr.clone(),
        profile,
        seed,
        gap: profile.gap,
        max_connections: horizon_netsim::proxy::DEFAULT_MAX_CONNECTIONS,
        single_connection: false,
        metrics: None,
    };
    let proxy = Arc::new(LinkProxy::start(config)?);
    let bound = proxy.local_addr();
    if !bound.ip().is_loopback() {
        eprintln!(
            "horizon-netsim: warning: listening on non-loopback address {bound}; forwarded bytes are unencrypted"
        );
    }
    println!(
        "horizon-netsim: listening on {bound} -> {target_addr} profile={} seed={seed} model={MODEL_VERSION}",
        profile_name.as_str()
    );

    let stop = Arc::new(AtomicBool::new(false));
    register_stop_signals(&stop);
    answer_commands(&proxy)?;

    let mut last_report = Instant::now();
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(200));
        if stats_secs > 0 && last_report.elapsed() >= Duration::from_secs(stats_secs) {
            println!("horizon-netsim: stats {}", proxy.stats());
            last_report = Instant::now();
        }
    }

    println!("horizon-netsim: exit {}", proxy.stats());
    proxy.shutdown();
    Ok(())
}

/// Answers the commands on standard input. Its end does not stop the program.
fn answer_commands(proxy: &Arc<LinkProxy>) -> Result<(), NetSimError> {
    let proxy = Arc::clone(proxy);
    std::thread::Builder::new()
        .name("horizon-netsim-commands".to_owned())
        .spawn(move || {
            for line in io::stdin().lines().map_while(Result::ok) {
                if let Some(answer) = answer_line(&proxy, &line) {
                    println!("{answer}");
                }
            }
        })
        .map(drop)
        .map_err(NetSimError::CommandThread)
}

fn next_value<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, NetSimError> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| NetSimError::InvalidArgument(format!("missing value for {flag}")))
}

#[cfg(unix)]
fn register_stop_signals(stop: &Arc<AtomicBool>) {
    let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(stop));
    let _ = signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(stop));
}

#[cfg(not(unix))]
fn register_stop_signals(_stop: &Arc<AtomicBool>) {}
