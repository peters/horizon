#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use horizon_hub::{
    DEFAULT_HUB_PORT, HubConfig, HubError, HubStore, Result, recordable_log_target, start_hub, unix_now_ms,
};
use horizon_sync_protocol::DeviceRole;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use uuid::Uuid;

const USAGE: &str = "Usage: horizon-hub <init|issue-token|create-pairing-code|revoke-device|list-devices|serve> [options]\n\
Options: --db PATH --bind 127.0.0.1:8787 --role full|view-and-approve --name NAME --node-id ID --device-id ID --ttl-secs N";

struct CliOpts {
    sub: String,
    db_path: PathBuf,
    bind: SocketAddr,
    role: DeviceRole,
    name: Option<String>,
    node_id: String,
    device_id: String,
    ttl_secs: u64,
}

fn next_val(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    args.next()
        .ok_or_else(|| HubError::Config(format!("{flag} requires a value")))
}

fn parse_cli(mut args: impl Iterator<Item = String>) -> Result<Option<CliOpts>> {
    let Some(sub) = args.next() else {
        println!("{USAGE}");
        return Ok(None);
    };
    if matches!(sub.as_str(), "--help" | "-h" | "help") {
        println!("{USAGE}");
        return Ok(None);
    }
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let mut opts = CliOpts {
        sub,
        db_path: home.join(".horizon/hub.sqlite"),
        bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_HUB_PORT),
        role: DeviceRole::Full,
        name: None,
        node_id: String::new(),
        device_id: String::new(),
        ttl_secs: 600,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--db" => opts.db_path = PathBuf::from(next_val(&mut args, "--db")?),
            "--bind" => {
                opts.bind = next_val(&mut args, "--bind")?
                    .parse()
                    .map_err(|e| HubError::Config(format!("invalid --bind: {e}")))?;
            }
            "--role" => {
                opts.role = match next_val(&mut args, "--role")?.as_str() {
                    "full" => DeviceRole::Full,
                    "view-and-approve" => DeviceRole::ViewAndApprove,
                    other => return Err(HubError::Config(format!("invalid --role '{other}'"))),
                };
            }
            "--name" => opts.name = Some(next_val(&mut args, "--name")?),
            "--node-id" => opts.node_id = next_val(&mut args, "--node-id")?,
            "--device-id" => opts.device_id = next_val(&mut args, "--device-id")?,
            "--ttl-secs" => {
                opts.ttl_secs = next_val(&mut args, "--ttl-secs")?
                    .parse()
                    .map_err(|e| HubError::Config(format!("invalid --ttl-secs: {e}")))?;
            }
            other => return Err(HubError::Config(format!("unknown option '{other}'"))),
        }
    }
    Ok(Some(opts))
}

fn run_cli() -> Result {
    let Some(opts) = parse_cli(std::env::args().skip(1))? else {
        return Ok(());
    };
    if opts.sub == "serve" {
        let mut cfg = HubConfig::new(opts.bind, opts.db_path.clone());
        if let Some(name) = &opts.name {
            cfg.home_name.clone_from(name);
        }
        let handle = start_hub(&cfg)?;
        if !opts.bind.ip().is_loopback() {
            tracing::warn!(bind = %handle.local_addr(), "non-loopback plaintext bind; place a TLS terminator in front of this listener");
        }
        tracing::info!(bind = %handle.local_addr(), store_id = handle.store_id(), db = %opts.db_path.display(), "horizon-hub listening");
        loop {
            std::thread::sleep(Duration::from_secs(3_600));
        }
    }
    let now_ms = unix_now_ms();
    let mut store = HubStore::open(&opts.db_path)?;
    match opts.sub.as_str() {
        "init" => println!("store_id={}", store.store_id()),
        "issue-token" => {
            let id = if opts.device_id.is_empty() {
                format!("dev-{}", &Uuid::new_v4().simple().to_string()[..12])
            } else {
                opts.device_id
            };
            let name = opts.name.as_deref().unwrap_or("Peer");
            let d = store.issue_device(&id, name, opts.role, &opts.node_id, now_ms)?;
            println!("device_id={}\ntoken={}", d.info.device_id, d.bearer_token.as_str());
        }
        "create-pairing-code" => {
            let c = store.create_pairing_code(opts.role, &opts.node_id, opts.ttl_secs.saturating_mul(1_000), now_ms)?;
            println!(
                "code_id={}\npairing_code={}\nexpires_at_ms={}",
                c.code_id,
                c.pairing_code.as_str(),
                c.expires_at_ms
            );
        }
        "revoke-device" => {
            if opts.device_id.is_empty() {
                return Err(HubError::Config("revoke-device requires --device-id".into()));
            }
            println!("revoked={}", store.revoke_device(&opts.device_id, now_ms)?);
        }
        "list-devices" => {
            for d in store.list_devices()? {
                let state = if d.revoked_at_ms.is_some() { "revoked" } else { "active" };
                println!(
                    "{}\t{:?}\t{}\t{}\t{}",
                    d.device_id, d.role, d.node_id, state, d.display_name
                );
            }
        }
        other => return Err(HubError::Config(format!("unknown subcommand '{other}'"))),
    }
    Ok(())
}

fn main() {
    let filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|d| tracing_subscriber::EnvFilter::try_new(d).ok())
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new("horizon_hub=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .finish()
        .with(tracing_subscriber::filter::filter_fn(recordable_log_target))
        .init();
    if let Err(err) = run_cli() {
        eprintln!("horizon-hub error: {err}");
        std::process::exit(2);
    }
}
