//! `horizon home network`: inspect the active away-device network share and loopback
//! SOCKS5 proxy, or stop the active share from the home (`SYNC-98`).

use std::fmt::Write as _;

use horizon_core::HorizonHome;
use horizon_core::sync::{NetworkProxyStatus, NetworkShareStatus, SyncHomeService};

use super::ipc::{ControlRequest, ControlResponse, send_control_request};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NetworkArgs {
    Status,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NetworkStatusView {
    pub proxy: NetworkProxyStatus,
    pub share: Option<NetworkShareStatus>,
}

impl NetworkStatusView {
    #[must_use]
    pub(crate) fn from_service(service: &SyncHomeService) -> Self {
        Self {
            proxy: service.network_proxy_status(),
            share: service.network_share_status(),
        }
    }
}

pub(crate) fn execute_network(horizon_home: &HorizonHome, args: NetworkArgs) -> Result<(), String> {
    match args {
        NetworkArgs::Status => match send_control_request(horizon_home, &ControlRequest::NetworkStatus) {
            Ok(ControlResponse::NetworkStatus(view)) => {
                print!("{}", format_network_status(&view));
                Ok(())
            }
            Ok(_) => Err("unexpected control response for 'horizon home network'".into()),
            Err(error) => Err(error.to_string()),
        },
        NetworkArgs::Stop => match send_control_request(horizon_home, &ControlRequest::NetworkStop) {
            Ok(ControlResponse::NetworkStopped { stopped: true }) => {
                println!("Stopped the active network share.");
                Ok(())
            }
            Ok(ControlResponse::NetworkStopped { stopped: false }) => {
                println!("No network share is active.");
                Ok(())
            }
            Ok(_) => Err("unexpected control response for 'horizon home network stop'".into()),
            Err(error) => Err(error.to_string()),
        },
    }
}

#[must_use]
pub(crate) fn format_network_status(view: &NetworkStatusView) -> String {
    let mut out = String::new();
    if let Some(share) = &view.share {
        let _ = writeln!(out, "Network share: active");
        if share.device_label.trim().is_empty() {
            let _ = writeln!(out, "  Device        {}", share.device_id);
        } else {
            let _ = writeln!(out, "  Device        {} ({})", share.device_label, share.device_id);
        }
        let network_label = if share.network_label.trim().is_empty() {
            "-"
        } else {
            share.network_label.as_str()
        };
        let _ = writeln!(out, "  Network       {network_label}");
        let _ = writeln!(out, "  Ranges        {}", share.cidrs.join(", "));
        let _ = writeln!(out, "  Open streams  {}", share.open_streams);
        let _ = writeln!(
            out,
            "  Traffic       {} B sent · {} B received",
            share.bytes_to_device, share.bytes_from_device
        );
        write_proxy_line(&mut out, &view.proxy, true);
        if let NetworkProxyStatus::Listening(addr) = view.proxy {
            out.push('\n');
            let _ = writeln!(out, "Examples:");
            let _ = writeln!(out, "  curl --socks5-hostname {addr} http://192.168.10.20/");
            let _ = writeln!(
                out,
                "  ssh -o ProxyCommand='nc -X 5 -x {addr} %h %p' user@192.168.10.20"
            );
        }
    } else {
        let _ = writeln!(out, "Network share: inactive");
        write_proxy_line(&mut out, &view.proxy, false);
    }
    out
}

fn write_proxy_line(out: &mut String, proxy: &NetworkProxyStatus, share_active: bool) {
    match proxy {
        NetworkProxyStatus::Listening(addr) if share_active => {
            let _ = writeln!(out, "  Proxy         socks5h://{addr}");
        }
        NetworkProxyStatus::Listening(addr) => {
            let _ = writeln!(
                out,
                "  Proxy         socks5h://{addr} (waiting for an away device to share)"
            );
        }
        NetworkProxyStatus::Disabled => {
            let _ = writeln!(out, "  Proxy         off (disabled: sync.network_proxy_port is 0)");
        }
        NetworkProxyStatus::BindFailed { port, error } => {
            let _ = writeln!(out, "  Proxy         off (could not bind 127.0.0.1:{port}: {error})");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use horizon_core::HorizonHome;
    use horizon_core::restart_drain::RestartDrain;
    use horizon_core::sync::{NetworkProxyStatus, NetworkShareStatus, SyncHomeConfig, SyncHomeService};

    use super::{NetworkArgs, NetworkStatusView, format_network_status};
    use crate::app::headless::HeadlessStopHandle;
    use crate::home_cli::ipc::{ControlRequest, ControlResponse, ControlServer, send_control_request};
    use crate::home_cli::{HomeCommand, parse_home_args};

    fn parse_home(raw: &[&str]) -> Result<HomeCommand, String> {
        let mut cfg: Option<PathBuf> = None;
        let mut iter = raw.iter().map(|s| (*s).to_owned()).peekable();
        parse_home_args(&mut iter, &mut cfg)
    }

    #[test]
    fn sync_network_cli_parses_network_subcommands() {
        assert_eq!(parse_home(&["network"]), Ok(HomeCommand::Network(NetworkArgs::Status)));
        assert_eq!(
            parse_home(&["network", "stop"]),
            Ok(HomeCommand::Network(NetworkArgs::Stop))
        );
        assert!(parse_home(&["network", "stop", "extra"]).is_err());
        assert!(parse_home(&["network", "unknown"]).is_err());
    }

    #[test]
    fn sync_network_cli_formats_active_inactive_and_proxy_off_states() {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 8789));
        let active = NetworkStatusView {
            proxy: NetworkProxyStatus::Listening(addr),
            share: Some(NetworkShareStatus {
                device_id: "dev-1".into(),
                device_label: "Away Laptop".into(),
                network_label: "Lab LAN".into(),
                cidrs: vec!["192.168.10.0/24".into(), "10.20.0.0/16".into()],
                open_streams: 3,
                bytes_to_device: 1_234,
                bytes_from_device: 5_678,
            }),
        };
        let rendered = format_network_status(&active);
        assert!(rendered.contains("Network share: active"), "{rendered}");
        assert!(rendered.contains("Away Laptop (dev-1)"), "{rendered}");
        assert!(rendered.contains("Lab LAN"), "{rendered}");
        assert!(rendered.contains("192.168.10.0/24, 10.20.0.0/16"), "{rendered}");
        assert!(rendered.contains("Open streams  3"), "{rendered}");
        assert!(rendered.contains("1234 B sent · 5678 B received"), "{rendered}");
        assert!(rendered.contains("socks5h://127.0.0.1:8789"), "{rendered}");
        assert!(rendered.contains("curl --socks5-hostname 127.0.0.1:8789"), "{rendered}");
        assert!(rendered.contains("nc -X 5 -x 127.0.0.1:8789"), "{rendered}");

        let inactive = NetworkStatusView {
            proxy: NetworkProxyStatus::Listening(addr),
            share: None,
        };
        let rendered_inactive = format_network_status(&inactive);
        assert!(
            rendered_inactive.contains("Network share: inactive"),
            "{rendered_inactive}"
        );
        assert!(
            rendered_inactive.contains("socks5h://127.0.0.1:8789 (waiting for an away device to share)"),
            "{rendered_inactive}"
        );

        let disabled = NetworkStatusView {
            proxy: NetworkProxyStatus::Disabled,
            share: None,
        };
        assert!(format_network_status(&disabled).contains("sync.network_proxy_port is 0"));

        let failed = NetworkStatusView {
            proxy: NetworkProxyStatus::BindFailed {
                port: 8789,
                error: "address in use".into(),
            },
            share: None,
        };
        let rendered_failed = format_network_status(&failed);
        assert!(rendered_failed.contains("could not bind 127.0.0.1:8789: address in use"));
    }

    #[test]
    fn sync_network_cli_ipc_reports_proxy_and_stops_when_inactive() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("home");
        std::fs::create_dir_all(&root).expect("mkdir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        }
        let home = HorizonHome::from_root(root.clone());
        let cfg = SyncHomeConfig::new(root, "home-net-ipc", "Home Net")
            .with_port(0)
            .with_tailnet_ips(Vec::new())
            .with_ephemeral_network_proxy();
        let service = Arc::new(Mutex::new(SyncHomeService::start(cfg).expect("start home")));
        let mut server = ControlServer::bind(
            &home,
            Arc::clone(&service),
            HeadlessStopHandle::new(),
            RestartDrain::new(),
        )
        .expect("bind control server");

        let status = send_control_request(&home, &ControlRequest::NetworkStatus).expect("network status");
        match status {
            ControlResponse::NetworkStatus(view) => {
                assert!(view.share.is_none());
                assert!(matches!(view.proxy, NetworkProxyStatus::Listening(_)));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let stop = send_control_request(&home, &ControlRequest::NetworkStop).expect("network stop");
        assert!(matches!(stop, ControlResponse::NetworkStopped { stopped: false }));

        server.shutdown();
        service
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop(Duration::from_millis(300));
    }
}
