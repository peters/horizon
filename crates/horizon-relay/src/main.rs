#![forbid(unsafe_code)]

use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use horizon_relay::{RelayConfig, RelayError, Result, recordable_log_target, start_relay};
use horizon_sync_protocol::validate_token_format;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use uuid::Uuid;

const DEFAULT_PORT: u16 = 7878;
const MAX_TOKEN_FILE_BYTES: u64 = 1024;

fn default_horizon_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join(".horizon")
}

fn read_private_token_file(path: &Path) -> Result<Option<String>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(RelayError::Io(err)),
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(RelayError::Config(format!(
            "token file '{}' must be a regular file, not a symlink",
            path.display()
        )));
    }
    if meta.len() > MAX_TOKEN_FILE_BYTES {
        return Err(RelayError::Config(format!(
            "token file '{}' exceeds {MAX_TOKEN_FILE_BYTES} bytes",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.mode() & 0o077 != 0 {
            return Err(RelayError::Config(format!(
                "token file '{}' must have private 0600 permissions",
                path.display()
            )));
        }
    }
    let mut file = std::fs::File::open(path)?;
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    let trimmed = contents.trim().to_string();
    if trimmed.is_empty() {
        return Ok(None);
    }
    validate_token_format(&trimmed).map_err(|err| RelayError::Config(err.to_string()))?;
    Ok(Some(trimmed))
}

fn create_private_token_file(path: &Path) -> Result<String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        if let Ok(meta) = std::fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return Err(RelayError::Config(format!(
                "refusing symlinked parent directory '{}'",
                parent.display()
            )));
        }
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
    }

    let generated = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600).custom_flags(libc_o_nofollow());
    }
    let mut file = opts.open(path)?;
    file.write_all(format!("{generated}\n").as_bytes())?;
    file.sync_all()?;
    Ok(generated)
}

#[cfg(target_os = "linux")]
const fn libc_o_nofollow() -> i32 {
    0o400_000
}

#[cfg(target_os = "macos")]
const fn libc_o_nofollow() -> i32 {
    0x0100
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
const fn libc_o_nofollow() -> i32 {
    0
}

fn parse_args() -> Result<RelayConfig> {
    let base = default_horizon_dir();
    let mut listen = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT);
    let mut db_path = base.join("relay.sqlite");
    let mut token_file = base.join("relay.token");
    let mut init_token = false;
    let mut explicit_token = std::env::var("HORIZON_RELAY_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => {
                let raw = args
                    .next()
                    .ok_or_else(|| RelayError::Config("--listen requires HOST:PORT".to_string()))?;
                listen = raw
                    .parse()
                    .map_err(|e| RelayError::Config(format!("invalid --listen '{raw}': {e}")))?;
            }
            "--db" => {
                let raw = args
                    .next()
                    .ok_or_else(|| RelayError::Config("--db requires a path".to_string()))?;
                db_path = PathBuf::from(raw);
            }
            "--token-file" => {
                let raw = args
                    .next()
                    .ok_or_else(|| RelayError::Config("--token-file requires a path".to_string()))?;
                token_file = PathBuf::from(raw);
            }
            "--init-token" => {
                init_token = true;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: horizon-relay [--listen HOST:PORT] [--db PATH] [--token-file PATH] [--init-token]\n\
                     Defaults to loopback 127.0.0.1:7878. Non-loopback binds require an explicit token via\n\
                     HORIZON_RELAY_TOKEN or an existing 0600 --token-file, and must be fronted by TLS (wss://)\n\
                     or bound to a private tunnel interface (such as Tailscale or SSH port forwarding)."
                );
                std::process::exit(0);
            }
            other => {
                return Err(RelayError::Config(format!("unknown argument '{other}'")));
            }
        }
    }

    let (token, token_is_explicit) = if let Some(tok) = explicit_token.take() {
        (tok, true)
    } else if let Some(existing) = read_private_token_file(&token_file)? {
        (existing, true)
    } else if listen.ip().is_loopback() || init_token {
        let created = create_private_token_file(&token_file)?;
        (created, init_token)
    } else {
        return Err(RelayError::Config(format!(
            "non-loopback --listen ({listen}) refused without an explicit authentication token; \
             set HORIZON_RELAY_TOKEN or pass --token-file pointing to an existing 0600 file"
        )));
    };

    let config = RelayConfig {
        listen,
        db_path,
        token,
        token_is_explicit,
    };
    config.validate()?;
    Ok(config)
}

fn init_tracing() {
    let env_filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|d| tracing_subscriber::EnvFilter::try_new(d).ok())
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new("horizon_relay=info"));
    let filter = tracing_subscriber::filter::filter_fn(recordable_log_target);
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_writer(std::io::stderr)
        .finish()
        .with(filter)
        .init();
}

fn main() {
    init_tracing();

    let config = match parse_args() {
        Ok(cfg) => cfg,
        Err(error) => {
            eprintln!("horizon-relay error: {error}");
            std::process::exit(2);
        }
    };

    let non_loopback = !config.listen.ip().is_loopback();
    let db_display = config.db_path.display().to_string();
    let handle = match start_relay(&config) {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("failed to start horizon-relay: {error}");
            std::process::exit(1);
        }
    };

    if non_loopback {
        tracing::warn!(
            listen = %handle.local_addr(),
            "horizon-relay is bound to a non-loopback plaintext TCP socket; terminate TLS (wss://) in front of this listener or restrict it to a private encrypted tunnel (Tailscale/SSH)"
        );
    }

    tracing::info!(
        listen = %handle.local_addr(),
        db = %db_display,
        "horizon-relay listening"
    );

    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}
