use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_core::sync::{
    DiscoveredHome, SyncDeviceRole, SyncHomeDiscovery, SyncPublisher, SyncPublisherConfig, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig, TailnetPeer, parse_tailscale_peers_json, probe_home_endpoint,
    probe_peers,
};
use horizon_hub::{HubConfig, HubError, HubHandle, start_hub, unix_now_ms};
use horizon_sync_protocol::RetentionPolicy;

fn hub_config(bind: SocketAddr, db_path: std::path::PathBuf, home_name: &str) -> HubConfig {
    let mut cfg = HubConfig::new(bind, db_path).with_home_name(home_name);
    cfg.ping_interval = Duration::from_millis(250);
    cfg.silence_timeout = Duration::from_secs(5);
    cfg.hello_timeout = Duration::from_millis(1_000);
    cfg.flush_interval = Duration::from_millis(30);
    cfg.retention = RetentionPolicy::new(25, 16_384);
    cfg
}

fn start_hub_with_publisher(
    bind: SocketAddr,
    dir: &std::path::Path,
    tag: &str,
    cfg_home_name: &str,
    node_id: &str,
    node_display_name: &str,
) -> (HubHandle, SyncPublisher) {
    let hub = start_hub(&hub_config(bind, dir.join(format!("{tag}.sqlite")), cfg_home_name)).expect("start hub");
    let addr = hub.local_addr();
    let issued = hub
        .with_store(|s| {
            s.issue_device(
                &format!("dev-{tag}"),
                node_display_name,
                SyncDeviceRole::Full,
                node_id,
                unix_now_ms(),
            )
        })
        .expect("issue node device");
    let ws_url = if addr.is_ipv6() {
        format!("ws://[{}]:{}/sync", addr.ip(), addr.port())
    } else {
        format!("ws://{}:{}/sync", addr.ip(), addr.port())
    };
    let mut pub_cfg = SyncPublisherConfig::new(
        &ws_url,
        &issued.bearer_token,
        &issued.info.device_id,
        node_id,
        node_display_name,
    );
    pub_cfg.poll_interval = Duration::from_millis(20);
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !publisher.is_online() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(publisher.is_online(), "publisher {node_id} failed to come online");
    (hub, publisher)
}

fn spawn_non_horizon_listener(bind: SocketAddr, response: Vec<u8>) -> (SocketAddr, Arc<AtomicBool>) {
    let listener = TcpListener::bind(bind).expect("bind fake listener");
    let local_addr = listener.local_addr().expect("fake addr");
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                    let mut sink = [0u8; 256];
                    let _ = stream.read(&mut sink);
                    let _ = stream.write_all(&response);
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    (local_addr, stop)
}

#[test]
fn probe_home_endpoint_distinguishes_valid_hubs_dead_ports_and_never_triggers_rate_limiter() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let any_v4: SocketAddr = "127.0.0.1:0".parse().expect("addr");

    let (hub_zulu, mut pub_zulu) =
        start_hub_with_publisher(any_v4, tmp.path(), "zulu", "Zulu Home", "node-zulu", "Zulu Node Raw");
    let (hub_alpha, mut pub_alpha) =
        start_hub_with_publisher(any_v4, tmp.path(), "alpha", "", "node-alpha", "Alpha Workstation");

    let dead_addr = {
        let ephemeral = TcpListener::bind(any_v4).expect("bind ephemeral");
        ephemeral.local_addr().expect("ephemeral addr")
    };
    let (non_http_addr, stop_non_http) = spawn_non_horizon_listener(any_v4, b"SSH-2.0-OpenSSH_9.7\r\n".to_vec());
    let wrong_proto_body = r#"{"horizon_sync_probe":1,"protocol_version":99,"home_name":"X","node_id":""}"#;
    let (wrong_proto_addr, stop_wrong_proto) = spawn_non_horizon_listener(
        any_v4,
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{wrong_proto_body}",
            wrong_proto_body.len()
        )
        .into_bytes(),
    );
    let blank_name_body = r#"{"horizon_sync_probe":1,"protocol_version":2,"home_name":"   ","node_id":""}"#;
    let (blank_name_addr, stop_blank_name) = spawn_non_horizon_listener(
        any_v4,
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{blank_name_body}",
            blank_name_body.len()
        )
        .into_bytes(),
    );

    let timeout = Duration::from_millis(750);
    assert_eq!(probe_home_endpoint(dead_addr, "dead-box", timeout), None);
    assert_eq!(probe_home_endpoint(non_http_addr, "ssh-box", timeout), None);
    assert_eq!(probe_home_endpoint(wrong_proto_addr, "future-box", timeout), None);

    let fallback_home =
        probe_home_endpoint(blank_name_addr, "fallback-host.ts.net", timeout).expect("blank name fallback");
    assert_eq!(fallback_home.name, "fallback-host.ts.net");
    assert_eq!(fallback_home.host, "fallback-host.ts.net");
    assert!(fallback_home.node_id.is_empty());

    let mut discovered_zulu: Option<DiscoveredHome> = None;
    for _ in 0..50 {
        discovered_zulu = probe_home_endpoint(hub_zulu.local_addr(), "zulu.tailnet.ts.net", timeout);
        assert!(discovered_zulu.is_some());
    }
    let zulu = discovered_zulu.expect("zulu discovered");
    assert_eq!(zulu.name, "Zulu Home");
    assert_eq!(zulu.host, "zulu.tailnet.ts.net");
    assert_eq!(zulu.port, hub_zulu.local_addr().port());
    assert_eq!(zulu.ws_url, format!("ws://zulu.tailnet.ts.net:{}/sync", zulu.port));
    assert_eq!(zulu.node_id, "node-zulu");

    let alpha = probe_home_endpoint(hub_alpha.local_addr(), "127.0.0.1", timeout).expect("alpha discovered");
    assert_eq!(alpha.name, "Alpha Workstation");
    assert_eq!(alpha.node_id, "node-alpha");

    // Verify 50 probes caused zero AuthRateLimiter 429 blocks by redeeming a single-use pairing code immediately.
    let pair = hub_zulu
        .with_store(|s| {
            s.create_pairing_code(SyncDeviceRole::ViewAndApprove, "", 60_000, unix_now_ms())
                .map_err(|e: HubError| e)
        })
        .expect("create pairing code");
    let local_ws_url = format!("ws://{}/sync", hub_zulu.local_addr());
    let mut sub_cfg = SyncSubscriberConfig::new(
        &local_ws_url,
        SyncSubscriberAuth::pairing_code(&pair.pairing_code),
        tmp.path().join("sub-cache.sqlite"),
        "dev-away-viewer",
        "Away Laptop",
        SyncDeviceRole::ViewAndApprove,
    );
    sub_cfg.poll_interval = Duration::from_millis(20);
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");
    let pair_deadline = Instant::now() + Duration::from_secs(3);
    while !sub.is_online() && Instant::now() < pair_deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        sub.is_online(),
        "subscriber pairing blocked after 50 probes: {:?}",
        sub.last_error()
    );
    assert!(sub.redeemed_bearer_token().is_some());

    stop_non_http.store(true, Ordering::Release);
    stop_wrong_proto.store(true, Ordering::Release);
    stop_blank_name.store(true, Ordering::Release);
    let _ = TcpStream::connect_timeout(&non_http_addr, Duration::from_millis(30));
    let _ = TcpStream::connect_timeout(&wrong_proto_addr, Duration::from_millis(30));
    let _ = TcpStream::connect_timeout(&blank_name_addr, Duration::from_millis(30));
    let _ = sub.shutdown(Duration::from_secs(1));
    let _ = pub_zulu.shutdown(Duration::from_secs(1));
    let _ = pub_alpha.shutdown(Duration::from_secs(1));
}

#[test]
fn probe_peers_and_worker_handle_discover_and_sort_tailnet_homes_off_ui_thread() {
    let tmp = tempfile::tempdir().expect("tempdir");
    if TcpListener::bind((Ipv4Addr::new(127, 0, 0, 2), 0)).is_ok() {
        verify_multi_v4_peer_discovery(tmp.path());
    } else if TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
        verify_dual_stack_peer_discovery(tmp.path());
    }
}

fn verify_multi_v4_peer_discovery(dir: &std::path::Path) {
    let ip_zulu = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let ip_alpha = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
    let ip_fake = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3));
    let ip_dead = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 4));

    let (hub_zulu, mut pub_zulu) = start_hub_with_publisher(
        SocketAddr::new(ip_zulu, 0),
        dir,
        "peer-zulu",
        "Zulu Studio",
        "node-zulu",
        "Zulu Studio",
    );
    let probe_port = hub_zulu.local_addr().port();
    let (_hub_alpha, mut pub_alpha) = start_hub_with_publisher(
        SocketAddr::new(ip_alpha, probe_port),
        dir,
        "peer-alpha",
        "",
        "node-alpha",
        "Alpha Lab",
    );
    let (fake_addr, stop_fake) = spawn_non_horizon_listener(
        SocketAddr::new(ip_fake, probe_port),
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
    );

    let status_json = format!(
        r#"{{
            "BackendState": "Running",
            "Self": {{
                "HostName": "travel-laptop",
                "DNSName": "travel-laptop.tailnet.ts.net.",
                "Online": true,
                "TailscaleIPs": ["100.64.99.99"]
            }},
            "Peer": {{
                "p1": {{ "HostName": "zulu-box", "DNSName": "zulu-box.tailnet.ts.net.", "Online": true, "TailscaleIPs": ["{ip_zulu}"] }},
                "p2": {{ "HostName": "alpha-box", "DNSName": "alpha-box.tailnet.ts.net.", "Online": true, "TailscaleIPs": ["{ip_alpha}"] }},
                "p3": {{ "HostName": "web-box", "DNSName": "web-box.tailnet.ts.net.", "Online": true, "TailscaleIPs": ["{ip_fake}"] }},
                "p4": {{ "HostName": "dead-box", "DNSName": "dead-box.tailnet.ts.net.", "Online": true, "TailscaleIPs": ["{ip_dead}"] }},
                "p5": {{ "HostName": "offline-hub", "DNSName": "offline-hub.tailnet.ts.net.", "Online": false, "TailscaleIPs": ["{ip_zulu}"] }}
            }}
        }}"#
    );
    let snap = parse_tailscale_peers_json(&status_json).expect("parse status");
    assert_eq!(snap.online_peers.len(), 4);

    let homes = probe_peers(&snap.online_peers, probe_port, Duration::from_millis(750));
    assert_eq!(homes.len(), 2);
    assert_eq!(homes[0].name, "Alpha Lab");
    assert_eq!(homes[0].host, "alpha-box.tailnet.ts.net");
    assert_eq!(
        homes[0].ws_url,
        format!("ws://alpha-box.tailnet.ts.net:{probe_port}/sync")
    );
    assert_eq!(homes[0].node_id, "node-alpha");
    assert_eq!(homes[1].name, "Zulu Studio");
    assert_eq!(homes[1].host, "zulu-box.tailnet.ts.net");
    assert_eq!(
        homes[1].ws_url,
        format!("ws://zulu-box.tailnet.ts.net:{probe_port}/sync")
    );
    assert_eq!(homes[1].node_id, "node-zulu");

    let woke = Arc::new(AtomicBool::new(false));
    let woke_bg = Arc::clone(&woke);
    let mut handle = SyncHomeDiscovery::new();
    handle.start_probe_peers_with_wake(snap.online_peers, probe_port, Duration::from_millis(750), move || {
        woke_bg.store(true, Ordering::Release);
    });
    assert!(handle.is_in_flight());
    let deadline = Instant::now() + Duration::from_secs(3);
    while !handle.poll() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!handle.is_in_flight());
    // The worker sends its result before it calls the wake, so the wake can
    // come a moment after the poll that sees the result.
    while !woke.load(Ordering::Acquire) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(woke.load(Ordering::Acquire));
    assert_eq!(handle.last_error(), None);
    assert_eq!(handle.homes(), homes.as_slice());

    stop_fake.store(true, Ordering::Release);
    let _ = TcpStream::connect_timeout(&fake_addr, Duration::from_millis(30));
    let _ = pub_zulu.shutdown(Duration::from_secs(1));
    let _ = pub_alpha.shutdown(Duration::from_secs(1));
}

fn verify_dual_stack_peer_discovery(dir: &std::path::Path) {
    let (hub_v4, mut pub_v4) = start_hub_with_publisher(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        dir,
        "mac-zulu",
        "Zulu Studio",
        "node-zulu",
        "Zulu Studio",
    );
    let port = hub_v4.local_addr().port();
    let (_hub_v6, mut pub_v6) = start_hub_with_publisher(
        SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
        dir,
        "mac-alpha",
        "Alpha Lab",
        "node-alpha",
        "Alpha Lab",
    );
    let peers = vec![
        TailnetPeer {
            host_name: "zulu-box".into(),
            dns_name: Some("zulu-box.tailnet.ts.net".into()),
            ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        },
        TailnetPeer {
            host_name: "alpha-box".into(),
            dns_name: Some("alpha-box.tailnet.ts.net".into()),
            ips: vec![IpAddr::V6(Ipv6Addr::LOCALHOST)],
        },
    ];
    let homes = probe_peers(&peers, port, Duration::from_millis(750));
    assert_eq!(homes.len(), 2);
    assert_eq!(homes[0].name, "Alpha Lab");
    assert_eq!(homes[1].name, "Zulu Studio");
    let _ = pub_v4.shutdown(Duration::from_secs(1));
    let _ = pub_v6.shutdown(Duration::from_secs(1));
}
